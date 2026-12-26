//! A program's preprocessed GLSL (any version from 110 to 460, compatibility or core) turned
//! into the Vulkan-flavoured GLSL 450 naga reads, then into validated naga modules (spec 1.6,
//! 2.2). The rewrite works on preprocessing tokens and never adds or removes a line of the pack's
//! code, so naga's line numbers map back through the preprocessor to the pack's files.
//!
//! What it does:
//! - Loose uniforms go into one uniform block shared by both stages (`bool` stored as `int`).
//! - Each sampler is split into a texture and a sampler object, combined again where it is used
//!   (`sampler2D(t, s)`), or passed as two arguments to the pack's own functions.
//! - The compatibility built-ins (`gl_Vertex`, `gl_MultiTexCoordN`, `gl_*Matrix`, `ftransform()`,
//!   `gl_FragData`, `gl_FragColor`, `gl_TexCoord`, `texture2D`...) become declarations of ours,
//!   named with the reserved prefix `hz_`; varyings get locations by name across the stages.
//! - The pack's `main` becomes `hz_main`, called by a `main` of ours that sets the inputs and
//!   adapts GL's conventions (spec 5.5): clip y is negated for every target but the window, so
//!   memory rows are GL's rows and `gl_FragCoord` needs no change, and clip z goes from GL's
//!   [-w, w] to [0, w], so stored depth is GL's window depth.
//!
//! Composite-style programs draw one quad from (0,0) to (1,1) with an identity model-view and an
//! orthographic projection onto it, the texture coordinate equal to the position (OQ-6).

use std::collections::BTreeMap;
use std::fmt::Write;

use naga::ShaderStage;
use naga::front::glsl::InterfaceLimits;
use sunrise_mod_pipeline::guard;

use crate::Preprocessed;

mod anonymous_structs;
mod array_constructors;
mod atomic_vectors;
mod buffer_bools;
mod defaults;
mod geometry;
mod image_parameters;
mod integer_bounds;
mod interface_blocks;
mod ordering;
mod reachability;
mod rewrite;
mod scan;
mod shadowed_types;
mod varyings;

pub use geometry::{GeometryInputs, translate_geometry};

use scan::{Stage, is_ident};
#[cfg(test)]
use varyings::{struct_parts, varying_parts};

/// What a program's stages need from the game.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Interface {
    /// The uniform block at binding 0: its size and each value's name, GLSL type and offset.
    /// Ours come first: `hz_target` (the target's width, height, 1/width, 1/height), and the
    /// fixed-function fog the compatibility `gl_Fog` reads (OQ-28): `hz_fog_color` (vanilla's fog
    /// colour) and `hz_fog` (density, start, end, 1 / (end - start)), then `hz_depth_linear`:
    /// 1 where `shadowtex0`, `shadowtex1`, `shadow` and `watershadow` (x to w) read through a
    /// plain sampler filter linearly, 0 where they take the nearest texel.
    pub uniform_size: u32,
    /// Translated members are listed in increasing offset order, but unlisted members can
    /// leave gaps. Each member's own byte range is within `initial_values`.
    pub uniforms: Vec<Uniform>,
    /// The full std140 block (`uniform_size` bytes); runtime values overwrite their members.
    pub initial_values: Vec<u8>,
    /// Each sampler: texture at `binding`, sampler object at `binding + 1`.
    pub samplers: Vec<Sampler>,
    /// The fragment stage's output locations.
    pub outputs: Vec<u32>,
    /// A gbuffers program reads `DRAW_UNIFORMS`: the block at set 2, binding 0, set per draw.
    pub draw: bool,
    /// The largest alpha the fragment stage throws away at or below, as packs cut their cutout
    /// textures (`if (color.a <= 0.5) discard;`) or as the alpha test does: a depth pass of the
    /// same geometry keeps no more than the program does.
    pub alpha_cut: Option<f32>,
    /// Storage images (`colorimg4`...), after the samplers.
    pub images: Vec<Image>,
    /// The SSBOs' bindings in set 4 (`bufferObject.<n>`).
    pub buffers: Vec<u32>,
    /// Where the vertex stage writes `hz_prepass_uv`, when `GbuffersInputs::prepass_uv` asked.
    pub prepass_uv: Option<u32>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Image {
    pub name: String,
    /// `image2D`, `uimage3D`...
    pub ty: String,
    /// The format qualifier (`rgba16f`).
    pub format: String,
    /// `readonly`, `writeonly`, empty for both, or `atomic` for an image an atomic function
    /// uses.
    pub access: String,
    pub binding: u32,
    /// A compute program's copy of image `before` as it was before the dispatch, which its
    /// loads read (see `ordering`).
    pub before: Option<String>,
}

/// A compute program (`deferred4_a.csh`): its module, what it reads and writes, and how many
/// work groups it runs: `workGroups`, or `workGroupsRender` times the target's size over the
/// local size (1, 1 when neither is set).
#[derive(Clone)]
pub struct ComputeProgram {
    pub module: naga::Module,
    pub interface: Interface,
    /// Non-fatal translation diagnostics, located in the authored source.
    pub notes: Vec<Error>,
    pub work_groups: Option<[u32; 3]>,
    pub work_groups_render: [f32; 2],
    /// `indirect.<pass>`: the counts come from a storage buffer instead, and `work_groups`
    /// is `None`.
    pub indirect: Option<crate::post::Indirect>,
}

/// The uniforms a gbuffers program reads per draw (5.3's "D"), in a block of their own
/// (`HzDraw`, std140: four ints, a vec4; 32 bytes) the game sets for each draw.
pub const DRAW_UNIFORMS: [(&str, &str); 5] = [
    ("renderStage", "int"),
    ("entityId", "int"),
    ("blockEntityId", "int"),
    ("currentRenderedItemId", "int"),
    ("entityColor", "vec4"),
];

#[derive(Clone, Debug, PartialEq)]
pub struct Uniform {
    pub name: String,
    /// The type the pack declared (`float`, `ivec2`, `mat4`; `bool` is stored as an `int`).
    pub ty: String,
    pub offset: u32,
    /// The member's std140 byte size, excluding any alignment gap before the next member.
    pub size: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Sampler {
    pub name: String,
    /// The type the pack declared: `sampler2D`, `sampler2DShadow`, `usampler2D`, `sampler3D`...
    pub ty: String,
    pub binding: u32,
}

/// A translation diagnostic at a pack file and line.
pub use sunrise_glsl::Error;

#[derive(Clone)]
pub struct Program {
    pub vertex: naga::Module,
    pub fragment: naga::Module,
    pub interface: Interface,
    /// The location each varying got between the stages, by its GLSL name (a matrix, array or
    /// struct varying by the name of each part). A varying the fragment stage never reads has
    /// none.
    pub varyings: std::collections::BTreeMap<String, u32>,
    /// Non-fatal translation diagnostics, located in the authored source.
    pub notes: Vec<Error>,
}

/// The corners of the quad a composite-style program draws (`hz_quad`, one per vertex of a
/// six-vertex triangle list): triangles (0, 1, 2) and (3, 4, 5) split the unit square along its
/// diagonal from (0, 0) to (1, 1).
pub const COMPOSITE_QUAD: [[f32; 2]; 6] = [
    [0.0, 0.0],
    [1.0, 0.0],
    [1.0, 1.0],
    [0.0, 0.0],
    [1.0, 1.0],
    [0.0, 1.0],
];

/// The function the pack's `main` becomes in a translated stage.
pub const PACK_MAIN: &str = "hz_main";

/// The function of a translated vertex stage that sets the vertex's inputs, runs
/// [`PACK_MAIN`] and takes its `gl_Position` to wgpu's clip space.
pub const VERTEX_RUN: &str = "hz_vertex";

/// What the input `global` of a composite-style vertex stage holds at quad corner `p` when the
/// pack's `main` starts, as [`VERTEX_RUN`] sets it: `gl_Vertex` and `gl_MultiTexCoord0`
/// (`hz_Vertex`, `hz_MultiTexCoord0`) are `vec4(p, 0, 1)`, the core profile's `vaPosition`
/// is `vec3(p, 0)` and its `vaUV0` is `p` (`rewrite::attribute_value`).
pub fn composite_input(global: &str, p: [f32; 2]) -> Option<Vec<f32>> {
    match global {
        "hz_Vertex" | "hz_MultiTexCoord0" => Some(vec![p[0], p[1], 0.0, 1.0]),
        "vaPosition" => Some(vec![p[0], p[1], 0.0]),
        "vaUV0" => Some(p.to_vec()),
        _ => None,
    }
}

/// Where the program draws, which decides the conventions of 5.5.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Target {
    /// Pack buffers: rows stored as GL stores them.
    Buffers,
    /// The window (`final`).
    Window,
    /// The window, from a `final` writing linear light (Sunrise's HDR extension, served:
    /// `Macros::define_sunrise_hdr`): after the pack's `main`, ours turns output 0's colour into
    /// what the frame stores (`LINEAR_ENCODE`).
    LinearWindow,
}

/// What a served `final`'s output 0 becomes, `@` naming it: linear light, 1.0 at paper white,
/// in the frame's gamma (vanilla's 2.2 power, values above 1 kept). A negative or NaN channel
/// is 0 first (`greaterThanEqual` is false for NaN), and the largest stored value is half
/// float's largest, 65504, so an infinity isn't written (docs/hdr-passes.md, rule 5). Alpha is
/// left as the pack wrote it.
const LINEAR_ENCODE: &str = "    vec3 hz_linear = @.rgb;\n    \
    hz_linear = mix(vec3(0.0), hz_linear, greaterThanEqual(hz_linear, vec3(0.0)));\n    \
    @.rgb = min(pow(hz_linear, vec3(1.0 / 2.2)), vec3(65504.0));\n";

/// What a gbuffers-style program's vertex stage reads. The game writes it: it knows its vertex
/// formats, the translator only places it.
#[derive(Clone, Debug, Default)]
pub struct GbuffersInputs {
    /// GLSL declarations: the vertex inputs and any bindings of set 1.
    pub declarations: String,
    /// GLSL statements that set `hz_Vertex`, `hz_Color`, `hz_MultiTexCoord0`,
    /// `hz_MultiTexCoord1` and `hz_Normal` (the compatibility inputs) for the vertex
    /// `gl_VertexIndex` names, run before the pack's `main`. That one is `hz_vertex_index`
    /// (a `uint`), as in the pack's code (its `gl_VertexID` and `gl_VertexIndex`).
    pub body: String,
    /// The value of each attribute a pack may declare (`mc_Entity`, `vaPosition`...), as a GLSL
    /// expression of the declared type's size; an attribute not listed reads zero. A listed
    /// name the vertex stage reads without declaring it is given to the stage too (an implicit
    /// input), when it is one of the game inputs a pack may read undeclared: terrain's
    /// `mc_chunkFade`, and the core-profile vertex attributes (`vaPosition`, `vaColor`,
    /// `vaUV0`, `vaUV1`, `vaUV2`, `vaNormal`).
    pub attributes: Vec<(String, String)>,
    /// GLSL statements run last in `main`, with `gl_Position` in wgpu's clip space. They may
    /// run the pack's vertex stage for another vertex: set `hz_vertex_index` and call
    /// `hz_vertex()`, which runs `body`, the pack's `main` and leaves that vertex's
    /// `gl_Position` in wgpu's clip space, and its outputs; so they call it for this vertex
    /// last. Each run starts with the pack's globals as the first did. Only where
    /// `hz_vertex_reruns` (a constant): a stage that writes an image or a buffer would write
    /// again, and isn't run twice; one that only reads them is.
    pub after: String,
    /// Declare a vertex output `vec2 hz_prepass_uv` past the pack's own varyings, for `after` to
    /// write and a depth pass to read (`Interface::prepass_uv`).
    pub prepass_uv: bool,
    /// The alpha test applied to output 0 (`gl_FragData[0]`, `gl_FragColor`), the loader's
    /// (3.2 `alphaTest.<program>`): `None` keeps every fragment. With `parts`, solid terrain's.
    pub alpha_test: Option<AlphaTest>,
    /// Solid and cutout terrain in one draw: each quad's fragments get its own part's alpha
    /// test, and `alphaTestRef` reads that test's reference.
    pub parts: Option<Parts>,
    /// The program may read `currentRenderedItemId` without declaring it, as Iris 1.11.7
    /// lets the hand's (observed with probe packs; terrain's may not).
    pub item_id_declared: bool,
    /// The depth test sees the far plane (window depth 1) unless the program writes
    /// `gl_FragDepth`, while `gl_FragCoord.z` stays the geometry's own: the sky shows only where
    /// nothing else drew, and reads its own depth as in Iris 1.11.7.
    pub far_depth: bool,
    /// `normals` and `specular` are bound as paged maps of the atlas `texture` reads
    /// (`sunrise-client-render`'s `paged_maps.rs`), not as images of its layout: the program's
    /// texture calls on them read through `hz_pagedTexture`.
    pub paged_maps: bool,
    /// Translucent terrain: a fragment behind the boats' water patches (`sunriseWaterMask`, the
    /// patches' depth, 1 where there are none) is discarded, so no water shows inside a hull
    /// (`RenderTypes.waterMask`), while the frame's depth stays the pack's own.
    pub water_mask: bool,
    /// The shadow pass's translucent terrain: a fragment inside a boat's water patch
    /// (`sunriseWaterPatch*`, camera-relative boxes) is discarded, so no water casts its light
    /// into a hull. Not with a geometry stage.
    pub water_patches: bool,
}

/// Terrain's two parts drawn in one pass (`GbuffersInputs::parts`).
#[derive(Clone, Debug)]
pub struct Parts {
    /// A GLSL `bool` expression of the vertex's inputs (set by `body`): its quad is solid
    /// terrain, not cutout. All four vertices of a quad agree.
    pub solid: String,
    /// Cutout terrain's alpha test.
    pub cutout_alpha_test: Option<AlphaTest>,
}

/// The sampler of the boats' water patches' depth (`GbuffersInputs::water_mask`).
pub const WATER_MASK: &str = "sunriseWaterMask";

/// How many boats' water patches the shadow pass keeps water out of (`GbuffersInputs::water_patches`).
pub const WATER_PATCHES: usize = 16;

/// A fragment stays when its output 0's alpha compares to `reference` as `op` says (a GLSL
/// comparison operator, `true` for GL's `ALWAYS`, `false` for `NEVER`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AlphaTest {
    pub op: &'static str,
    pub reference: f32,
}

impl AlphaTest {
    /// `alphaTest.<program>`'s value: `off`, or a GL comparison and a reference.
    pub fn parse(value: &str) -> Option<Option<Self>> {
        let mut words = value.split_whitespace();
        let func = words.next()?;
        if func == "off" {
            return Some(None);
        }
        let op = match func.trim_start_matches("GL_") {
            "NEVER" => "false",
            "LESS" => "<",
            "EQUAL" => "==",
            "LEQUAL" => "<=",
            "GREATER" => ">",
            "NOTEQUAL" => "!=",
            "GEQUAL" => ">=",
            "ALWAYS" => return Some(None),
            _ => return None,
        };
        let reference = words.next()?.parse().ok()?;
        Some(Some(Self { op, reference }))
    }
}

/// Translates a composite-style program (`composite`, `deferred`, `final`...), for a device with
/// `limits` (the stage interface's, [`InterfaceLimits`]).
pub fn translate_composite(
    vertex: &Preprocessed,
    fragment: &Preprocessed,
    target: Target,
    limits: InterfaceLimits,
) -> Result<Program, Vec<Error>> {
    translate(vertex, fragment, target, None, false, limits)
}

/// Translates a gbuffers-style program (`gbuffers_terrain`...) drawing the game's geometry
/// described by `inputs`, into `target` (the pack's buffers), for a device with `limits`.
pub fn translate_gbuffers(
    vertex: &Preprocessed,
    fragment: &Preprocessed,
    target: Target,
    inputs: &GbuffersInputs,
    limits: InterfaceLimits,
) -> Result<Program, Vec<Error>> {
    translate(vertex, fragment, target, Some(inputs), false, limits)
}

/// Translates a shadow program (`shadow`, `shadow_water`...) drawing the game's geometry
/// described by `inputs` from the shadow light: its model-view and projection matrices are the
/// shadow camera's (5.2), for a device with `limits`.
pub fn translate_shadow(
    vertex: &Preprocessed,
    fragment: &Preprocessed,
    inputs: &GbuffersInputs,
    limits: InterfaceLimits,
) -> Result<Program, Vec<Error>> {
    translate(
        vertex,
        fragment,
        Target::Buffers,
        Some(inputs),
        true,
        limits,
    )
}

/// The matrices of the compatibility profile in a gbuffers-style program, from the frame's.
const GBUFFERS_MATRICES: &str = "    hz_ModelViewMatrix = gbufferModelView;\n    \
     hz_ProjectionMatrix = gbufferProjection;\n    \
     hz_ModelViewProjectionMatrix = gbufferProjection * gbufferModelView;\n    \
     hz_ModelViewMatrixInverse = gbufferModelViewInverse;\n    \
     hz_ProjectionMatrixInverse = gbufferProjectionInverse;\n    \
     hz_NormalMatrix = mat3(gbufferModelView);\n";

/// The type of a game input a vertex stage may read without declaring it: terrain's
/// `mc_chunkFade`, and the core-profile vertex attributes (`vaPosition`...) that a
/// `#version 130` line program reads as it would in a core-profile one (Complementary
/// Reimagined r5.9.3's `gbuffers_line`).
fn implicit_input_type(name: &str) -> Option<&'static str> {
    Some(match name {
        "mc_chunkFade" => "float",
        "vaPosition" | "vaNormal" => "vec3",
        "vaColor" => "vec4",
        "vaUV0" => "vec2",
        "vaUV1" | "vaUV2" => "ivec2",
        _ => return None,
    })
}

/// The game inputs `vertex` reads without declaring them, as (name, value, type): each of
/// `given` (`GbuffersInputs::attributes`) with an `implicit_input_type` that the stage names and
/// doesn't declare (`scanned`, the stage's scan): an attribute (`in`, `attribute`), a uniform,
/// a constant, a variable, a struct, a block, its instance or, without one, its member of that
/// name keeps its own.
fn implicit_inputs<'a>(
    given: &'a [(String, String)],
    vertex: &Preprocessed,
    scanned: &Stage,
) -> Vec<(&'a str, &'a str, &'static str)> {
    given
        .iter()
        .filter_map(|(name, value)| {
            Some((name.as_str(), value.as_str(), implicit_input_type(name)?))
        })
        .filter(|(name, _, _)| {
            uses_name(vertex.code(), name)
                && !scanned.globals.contains(*name)
                && !scanned.declared.contains(*name)
        })
        .collect()
}

/// Whether `code` names `name` (a whole identifier).
fn uses_name(code: &str, name: &str) -> bool {
    let ident = |c: char| c.is_ascii_alphanumeric() || c == '_';
    code.match_indices(name)
        .any(|(at, _)| !code[..at].ends_with(ident) && !code[at + name.len()..].starts_with(ident))
}

/// Translates the two stages, refusing any preparation rewrite that invalidates its stage's map.
fn translate(
    vertex: &Preprocessed,
    fragment: &Preprocessed,
    target: Target,
    gbuffers: Option<&GbuffersInputs>,
    shadow: bool,
    limits: InterfaceLimits,
) -> Result<Program, Vec<Error>> {
    translate_inner(vertex, fragment, target, gbuffers, shadow, limits)
}

pub(super) fn translate_inner(
    vertex: &Preprocessed,
    fragment: &Preprocessed,
    target: Target,
    gbuffers: Option<&GbuffersInputs>,
    shadow: bool,
    limits: InterfaceLimits,
) -> Result<Program, Vec<Error>> {
    let matrices = if shadow {
        GBUFFERS_MATRICES.replace("gbuffer", "shadow")
    } else {
        GBUFFERS_MATRICES.to_owned()
    };
    let vertex_flat = reachability::prepare(vertex).map_err(|error| vec![error])?;
    let fragment_flat = reachability::prepare(fragment).map_err(|error| vec![error])?;
    let vertex = vertex_flat.as_ref().unwrap_or(vertex);
    let fragment = fragment_flat.as_ref().unwrap_or(fragment);
    // A `bool` member of a storage buffer travels as a `uint` (`buffer_bools`).
    let ((vertex_bools, vertex_bool_errors), (fragment_bools, fragment_bool_errors)) = (
        buffer_bools::rewrite(vertex),
        buffer_bools::rewrite(fragment),
    );
    let vertex = vertex_bools.as_ref().unwrap_or(vertex);
    let fragment = fragment_bools.as_ref().unwrap_or(fragment);
    // The declarations each stage gets, put in once: the boats' water patches (`GbuffersInputs::
    // water_patches`), the vertex's camera-relative place to the fragment and the patches' boxes,
    // then the patches' depth (`GbuffersInputs::water_mask`) that our `main` reads.
    let varying = |pp: &Preprocessed, dir: &str| {
        let old = pp.version.as_ref().is_none_or(|(v, _)| *v < 130);
        format!(
            "{} vec3 sunrisePatchPos;",
            if old { "varying" } else { dir }
        )
    };
    let patches = gbuffers.is_some_and(|g| g.water_patches);
    let mut vertex_declarations: Vec<String> = Vec::new();
    let mut fragment_declarations: Vec<String> = Vec::new();
    if patches {
        vertex_declarations.push(varying(vertex, "out"));
        fragment_declarations.push(varying(fragment, "in"));
        fragment_declarations.push("uniform int sunriseWaterPatchCount;".to_owned());
        fragment_declarations
            .extend((0..2 * WATER_PATCHES).map(|k| format!("uniform vec4 sunriseWaterPatch{k};")));
    }
    if gbuffers.is_some_and(|g| g.water_mask) {
        fragment_declarations.push(format!("uniform sampler2D {WATER_MASK};"));
    }
    let declared = |pp: &Preprocessed, declarations: &[String]| {
        (!declarations.is_empty()).then(|| pp.with_declaration(&declarations.join("\n")))
    };
    let patch_vertex = declared(vertex, &vertex_declarations);
    let vertex = patch_vertex.as_ref().unwrap_or(vertex);
    let patch_fragment = declared(fragment, &fragment_declarations);
    let fragment = patch_fragment.as_ref().unwrap_or(fragment);
    let mut v = Stage::scan(vertex, ShaderStage::Vertex);
    let mut f = Stage::scan(fragment, ShaderStage::Fragment);
    v.gbuffers = gbuffers.is_some();
    f.gbuffers = gbuffers.is_some();
    v.paged_maps = gbuffers.is_some_and(|g| g.paged_maps);
    f.paged_maps = v.paged_maps;
    // A vertex stage the game's `after` runs again starts each run with the pack's globals as
    // the first run does: an uninitialized one from `hz_zero_<name>`, of its type and never
    // written, declared after it; one with an initializer from `hz_init_*`, as always. The
    // zeros follow what the initializers write at the statement's `;` (`T a, b = 1.0;`).
    let run_again = gbuffers.is_some_and(|g| g.after.contains("hz_vertex()"));
    if run_again {
        let mut zeros: BTreeMap<usize, String> = BTreeMap::new();
        for (end, name, ty) in &v.uninitialized {
            let text = zeros
                .entry(*end)
                .or_insert_with(|| v.replaced.get(end).cloned().unwrap_or_else(|| ";".into()));
            write!(text, " {ty} hz_zero_{name};").unwrap();
        }
        v.replaced.extend(zeros);
    }
    let mut errors: Vec<Error> = v
        .errors
        .drain(..)
        .chain(f.errors.drain(..))
        .chain(vertex_bool_errors)
        .chain(fragment_bool_errors)
        .collect();

    // One uniform block and one set of samplers for both stages.
    let mut uniforms: BTreeMap<String, String> = BTreeMap::new();
    if gbuffers.is_some() {
        for name in [
            "gbufferModelView",
            "gbufferModelViewInverse",
            "gbufferProjection",
            "gbufferProjectionInverse",
        ] {
            uniforms.insert(name.to_owned(), "mat4".to_owned());
            if shadow {
                uniforms.insert(name.replace("gbuffer", "shadow"), "mat4".to_owned());
            }
        }
    }
    // A game-given attribute may read the previous frame's matrices (`at_velocity`): they join
    // the block when the pack declares that attribute, whether or not it declares them.
    if let Some(inputs) = gbuffers {
        for (name, _, _) in &v.attributes {
            let Some((_, given)) = inputs.attributes.iter().find(|a| &a.0 == name) else {
                continue;
            };
            for matrix in ["gbufferPreviousModelView", "gbufferPreviousProjection"] {
                if given.contains(matrix) {
                    uniforms.insert(matrix.to_owned(), "mat4".to_owned());
                }
            }
        }
    }
    let mut samplers: BTreeMap<String, String> = BTreeMap::new();
    for stage in [&v, &f] {
        for (name, ty, at) in &stage.uniforms {
            // Read through the compatibility profile's matrices instead (`rewrite`), where this
            // stage reads them so (`core_matrix`).
            if stage.core_matrix(name).is_some() {
                continue;
            }
            if let Some(old) = uniforms.insert(name.clone(), ty.clone())
                && &old != ty
            {
                errors.push(stage.error(
                    *at,
                    &format!("`{name}` is `{old}` in one stage and `{ty}` in the other"),
                ));
            }
        }
        for (name, ty) in &stage.samplers {
            samplers.insert(name.clone(), ty.clone());
        }
    }
    if gbuffers.is_some() {
        // The references use the geometry transform state instead of a second frame slot.
        for name in ["projectionMatrix", "modelViewMatrix"] {
            if uniforms.get(name).is_some_and(|ty| ty == "mat4") {
                uniforms.remove(name);
            }
        }
        // A compatibility-profile stage keeps reading the frame's `normalMatrix`.
        let normal = "normalMatrix";
        if uniforms.get(normal).is_some_and(|ty| ty == "mat3")
            && [&v, &f].into_iter().all(|stage| {
                stage.core_matrix(normal).is_some()
                    || !stage.uniforms.iter().any(|(name, ..)| name == normal)
            })
        {
            uniforms.remove(normal);
        }
        // The fragment stage's own `textureMatrix` keeps its frame slot (it reads zero).
        if !f.uniforms.iter().any(|(n, _, _)| n == "textureMatrix")
            && uniforms.get("textureMatrix").is_some_and(|ty| ty == "mat4")
        {
            uniforms.remove("textureMatrix");
        }
    }
    // Terrain's parts whose alpha tests differ: the vertex stage tells the fragment stage its
    // quad's part (`hz_cutout`, flat), which picks the test and `alphaTestRef`.
    let parts = gbuffers.and_then(|g| {
        let p = g.parts.as_ref()?;
        let tests = [g.alpha_test, p.cutout_alpha_test];
        (tests[0] != tests[1]).then_some((p.solid.as_str(), tests))
    });
    // `alphaTestRef` is the program's alpha test reference: a constant of the program, or
    // with `parts` the quad's part's, set first in each stage's `main`.
    let reference = |t: Option<AlphaTest>| t.map_or(0.0, |t| t.reference);
    let alpha_test_ref = gbuffers
        .filter(|_| uniforms.get("alphaTestRef").is_some_and(|t| t == "float"))
        .map(|g| reference(g.alpha_test));
    let part_ref = parts
        .filter(|_| alpha_test_ref.is_some())
        .map(|(_, [solid, cutout])| {
            format!(
                "    alphaTestRef = hz_cutout == 0u ? {:?} : {:?};\n",
                reference(solid),
                reference(cutout)
            )
        });
    if alpha_test_ref.is_some() {
        uniforms.remove("alphaTestRef");
    }
    // Per-draw values move to their own block; another type than the documented one keeps
    // the frame's block (and reads zero).
    let mut draw = false;
    if gbuffers.is_some() {
        for (name, ty) in DRAW_UNIFORMS {
            if uniforms.get(name).is_some_and(|t| t == ty) {
                uniforms.remove(name);
                draw = true;
            }
        }
        // Where Iris declares `currentRenderedItemId` itself, a program may read it undeclared;
        // `HzDraw` declares it.
        let item = "currentRenderedItemId";
        draw |= gbuffers.is_some_and(|g| g.item_id_declared)
            && !uniforms.contains_key(item)
            && [vertex, fragment]
                .iter()
                .any(|pp| uses_name(pp.code(), item));
    }
    let samplers: Vec<Sampler> = samplers
        .into_iter()
        .enumerate()
        .map(|(i, (name, ty))| Sampler {
            name,
            ty,
            binding: 1 + 2 * i as u32,
        })
        .collect();
    let images = bind_images([&v, &f], samplers.len());

    let varyings::Varyings {
        locations,
        split,
        private,
    } = varyings::assign(&v, &f, &mut errors, limits.inter_stage_variables as usize);

    // Past the pack's varyings, and past `hz_cutout` when the program draws terrain's two parts:
    // both at the first free place made every such program invalid ("Multiple bindings at
    // location 8"), and a phone on the Auto profile then drew its terrain without the pack (0.9.0).
    let prepass_uv = gbuffers
        .filter(|g| g.prepass_uv)
        .map(|_| locations.len() as u32 + u32::from(parts.is_some()));

    // Inputs the game gives that the vertex stage reads without declaring them (terrain's
    // fade, a line program's `vaPosition`...): injected only when the renderer provides the
    // value; a declared attribute and an authored global of that name keep their own.
    let implicit = implicit_inputs(
        gbuffers
            .map(|g| g.attributes.as_slice())
            .unwrap_or_default(),
        vertex,
        &v,
    );
    let header = |stage: &Stage| {
        let mut h = resources(&uniforms, &samplers, &images);
        match (alpha_test_ref, &part_ref) {
            (Some(_), Some(_)) => h.push_str("float alphaTestRef;\n"),
            (Some(reference), None) => {
                writeln!(h, "const float alphaTestRef = {reference:?};").unwrap()
            }
            (None, _) => {}
        }
        if parts.is_some() {
            let direction = match stage.kind {
                ShaderStage::Vertex => "out",
                _ => "in",
            };
            writeln!(
                h,
                "layout(location = {}) flat {direction} uint hz_cutout;",
                locations.len()
            )
            .unwrap();
        }
        if draw {
            h.push_str(
                "layout(set = 2, binding = 0) uniform HzDraw { int renderStage; int entityId; \
                 int blockEntityId; int currentRenderedItemId; vec4 entityColor; };\n",
            );
        }
        let direction = if stage.kind == ShaderStage::Vertex {
            "out"
        } else {
            "in"
        };
        for (name, (location, decl)) in &locations {
            writeln!(
                h,
                "layout(location = {location}) {direction} {}",
                decl.replace("@", name)
            )
            .unwrap();
        }
        for (name, (global, _)) in split.iter().filter(|(_, (g, _))| !g.is_empty()) {
            writeln!(h, "{}", global.replace("@", name)).unwrap();
        }
        if stage.kind == ShaderStage::Vertex {
            for decl in &private {
                writeln!(h, "{decl}").unwrap();
            }
        }
        if let (Some(inputs), ShaderStage::Vertex) = (gbuffers, stage.kind) {
            h.push_str(&inputs.declarations);
            // False in a stage that writes an image or a buffer, translated again for it.
            writeln!(h, "\nuint hz_vertex_index;\n{RUNS_AGAIN}").unwrap();
            if let Some(at) = prepass_uv {
                writeln!(h, "layout(location = {at}) out vec2 hz_prepass_uv;").unwrap();
            }
            for (name, _, ty) in &implicit {
                writeln!(h, "{ty} {name};").unwrap();
            }
        }
        h.push_str(&stage.prelude());
        h
    };
    let flip = if target == Target::Buffers { "-" } else { "" };
    let fog =
        "    hz_Fog = hz_FogParameters(hz_fog_color, hz_fog.x, hz_fog.y, hz_fog.z, hz_fog.w);\n";
    // The pack's vertex stage for one vertex: its inputs, its `main`, `gl_Position` in wgpu's
    // clip space. Ours runs it once, for `hz_vertex_index` in a gbuffers program; the game's
    // `after` may run it again (`GbuffersInputs::after`).
    let mut vertex_main = format!("\nvoid {VERTEX_RUN}() {{\n");
    match gbuffers {
        None => vertex_main.push_str(
            "    vec2 hz_p = hz_quad[gl_VertexIndex];\n    hz_Vertex = vec4(hz_p, 0.0, 1.0);\n    \
             hz_MultiTexCoord0 = hz_Vertex;\n    hz_Color = vec4(1.0);\n    hz_Normal = vec3(0.0, 0.0, 1.0);\n",
        ),
        Some(inputs) => vertex_main.push_str(&inputs.body.replace("gl_VertexIndex", "hz_vertex_index")),
    }
    for (name, given, ty) in &implicit {
        writeln!(vertex_main, "    {name} = {ty}({given});").unwrap();
    }
    if let Some((solid, _)) = parts {
        writeln!(vertex_main, "    hz_cutout = ({solid}) ? 0u : 1u;").unwrap();
        vertex_main.push_str(part_ref.as_deref().unwrap_or_default());
    }
    for (name, value, ty) in &v.attributes {
        let value = match gbuffers {
            // Our quad's values for a composite.
            None => value.clone(),
            // The game's, or zero for anything it doesn't provide.
            Some(inputs) => match inputs.attributes.iter().find(|a| &a.0 == name) {
                Some((_, given)) => format!("{ty}({given})"),
                None => format!("{ty}(0)"),
            },
        };
        writeln!(vertex_main, "    {name} = {value};").unwrap();
    }
    vertex_main.push_str(fog);
    if run_again {
        for (_, name, _) in &v.uninitialized {
            let global = v.written_name(name);
            writeln!(vertex_main, "    {global} = hz_zero_{name};").unwrap();
        }
    }
    for name in &v.inits {
        writeln!(vertex_main, "    {name} = hz_init_{name}();").unwrap();
    }
    write!(
        vertex_main,
        "    {PACK_MAIN}();\n    gl_Position = vec4(gl_Position.x, {flip}gl_Position.y, (gl_Position.z + gl_Position.w) * 0.5, gl_Position.w);\n}}\n\nvoid main() {{\n"
    )
    .unwrap();
    if gbuffers.is_some() {
        vertex_main.push_str(&matrices);
        vertex_main.push_str("    hz_vertex_index = gl_VertexIndex;\n");
    }
    writeln!(
        vertex_main,
        "    hz_vertex();\n{}",
        gbuffers.map_or("", |g| &g.after)
    )
    .unwrap();
    if patches {
        vertex_main.push_str("    sunrisePatchPos = hz_Vertex.xyz;\n");
    }
    // A struct's own declaration is the pack's: only a stage that declares it copies it.
    let declared = |list: &[scan::Var], name: &str, global: &str| {
        !global.is_empty() || list.iter().any(|var| var.name == name)
    };
    for (name, (global, copies)) in &split {
        if !declared(&v.outs, name, global) {
            continue;
        }
        for (part, access) in copies {
            writeln!(vertex_main, "    {part} = {name}{access};").unwrap();
        }
    }
    vertex_main.push_str("}\n");
    let mut fragment_main = String::from("\nvoid main() {\n");
    if gbuffers.is_some() {
        fragment_main.push_str(&matrices);
    }
    fragment_main.push_str(part_ref.as_deref().unwrap_or_default());
    fragment_main.push_str(fog);
    if f.frag_coord {
        fragment_main.push_str(match target {
            Target::Window | Target::LinearWindow => "    hz_FragCoord = vec4(gl_FragCoord.x, hz_target.y - gl_FragCoord.y, gl_FragCoord.zw);\n",
            Target::Buffers => "    hz_FragCoord = gl_FragCoord;\n",
        });
    }
    for (name, (global, copies)) in &split {
        if !declared(&f.ins, name, global) {
            continue;
        }
        for (part, access) in copies {
            writeln!(fragment_main, "    {name}{access} = {part};").unwrap();
        }
    }
    for name in &f.inits {
        writeln!(fragment_main, "    {name} = hz_init_{name}();").unwrap();
    }
    if gbuffers.is_some_and(|g| g.far_depth) {
        fragment_main.push_str("    gl_FragDepth = 1.0;\n");
    }
    // Inside a boat's water patch (`GbuffersInputs::water_patches`): each box is a corner and
    // its y range, then its two horizontal edges; water there, a little below and above (waves),
    // casts nothing. Direct unrolled checks avoid local array allocations and spilling (#14782).
    if patches {
        fragment_main.push_str("    if (sunriseWaterPatchCount > 0) {\n        vec2 hz_p = sunrisePatchPos.xz;\n        float hz_y = sunrisePatchPos.y;\n");
        for k in 0..WATER_PATCHES {
            let (a, b) = (2 * k, 2 * k + 1);
            let prefix = if k == 0 {
                String::new()
            } else {
                format!("if (sunriseWaterPatchCount > {k}) ")
            };
            writeln!(
                fragment_main,
                "        {prefix}{{\n            \
                 vec2 hz_d = hz_p - sunriseWaterPatch{a}.xy;\n            \
                 float hz_s = dot(hz_d, sunriseWaterPatch{b}.xy) / max(dot(sunriseWaterPatch{b}.xy, sunriseWaterPatch{b}.xy), 1e-6);\n            \
                 float hz_t = dot(hz_d, sunriseWaterPatch{b}.zw) / max(dot(sunriseWaterPatch{b}.zw, sunriseWaterPatch{b}.zw), 1e-6);\n            \
                 if (hz_s >= 0.0 && hz_s <= 1.0 && hz_t >= 0.0 && hz_t <= 1.0\n                \
                 && hz_y >= sunriseWaterPatch{a}.z - 0.5 && hz_y <= sunriseWaterPatch{a}.w + 0.25) {{ discard; }}\n        }}"
            )
            .unwrap();
        }
        fragment_main.push_str("    }\n");
    }
    // Behind a boat's water patch, within 3% of its distance (the water's surface lies at the
    // patch, and packs wave it): no water there. Depth 1 is no patch.
    if gbuffers.is_some_and(|g| g.water_mask) {
        writeln!(
            fragment_main,
            "    float hz_mask = texelFetch(sampler2D({WATER_MASK}, hz_s_{WATER_MASK}), ivec2(gl_FragCoord.xy), 0).r;\n    \
             if (textureSize(sampler2D({WATER_MASK}, hz_s_{WATER_MASK}), 0).x > 1 && hz_mask < 1.0\n        \
             && gl_FragCoord.z > hz_mask - 0.03 * (1.0 - hz_mask)) {{ discard; }}"
        )
        .unwrap();
    }
    fragment_main.push_str("    hz_main();\n");
    for copy in &f.out_copies {
        writeln!(fragment_main, "    {copy}").unwrap();
    }
    if target == Target::LinearWindow
        && let Some(color) = f.color_output(0)
    {
        fragment_main.push_str(&LINEAR_ENCODE.replace('@', &color));
    }
    // With `out` variables the pack tests alpha itself.
    if let Some(g) = gbuffers
        && f.outputs.contains(&0)
        && !f.frag_outs.iter().any(|(n, _)| *n == 0)
    {
        match parts {
            Some((_, [solid, cutout])) => writeln!(
                fragment_main,
                "    if (hz_cutout == 0u) {{\n    {}    }} else {{\n    {}    }}",
                alpha_test(solid),
                alpha_test(cutout)
            )
            .unwrap(),
            None => fragment_main.push_str(&alpha_test(g.alpha_test)),
        }
    }
    // A NaN or an infinity written to a buffer stays there: in a pack's history (TAA) it spreads
    // over the whole picture for good. Adreno makes them where desktop GPUs give a finite value
    // (a flooded pond turned Complementary black); GL leaves both undefined, so they become 0.
    for n in &f.outputs {
        let name = match f.frag_outs.iter().find(|(at, _)| at == n) {
            Some((_, decl)) => float_output(decl),
            None => Some(format!("hz_out{n}")),
        };
        if let Some(name) = name {
            writeln!(fragment_main, "    {name} = hz_finite({name});").unwrap();
        }
    }
    fragment_main.push_str("}\n");

    let (v_header, f_header) = (header(&v), header(&f));
    let v_code = format!("{}{vertex_main}", v.rewrite(&samplers, &uniforms));
    let f_code = format!("{}{fragment_main}", f.rewrite(&samplers, &uniforms));
    if !errors.is_empty() {
        return Err(errors);
    }
    let mut vertex_module = compile(&v, &v_header, &v_code, limits);
    // A stage that writes an image or a buffer runs once per vertex: run again by the game's
    // `after`, it would write twice. One that only reads them is run again like any other.
    if run_again && vertex_module.as_ref().is_ok_and(writes_storage) {
        let once = v_header.replacen(RUNS_AGAIN, RUNS_ONCE, 1);
        vertex_module = compile(&v, &once, &v_code, limits);
    }
    let fragment_module = compile(&f, &f_header, &f_code, limits);
    let (vertex, fragment) = match (vertex_module, fragment_module) {
        (Ok(v), Ok(f)) => (v, f),
        (a, b) => return Err(a.err().into_iter().chain(b.err()).flatten().collect()),
    };
    let (initial_values, notes) = defaults::merge([(&v, &vertex), (&f, &fragment)])?;
    let (uniform_size, members) = block_layout(&fragment);
    let uniforms = members
        .into_iter()
        .filter_map(|(member, offset, size)| {
            let name = member
                .strip_prefix("hz_bool_")
                .unwrap_or(&member)
                .to_owned();
            let ty = if name.starts_with("hz_") {
                "vec4".to_owned()
            } else {
                uniforms.get(&name)?.clone()
            };
            Some(Uniform {
                name,
                ty,
                offset,
                size,
            })
        })
        .collect();
    let outputs = f.outputs.iter().copied().collect();
    let tested = gbuffers
        .and_then(|g| g.alpha_test)
        .filter(|t| t.op.starts_with('>'))
        .map(|t| t.reference);
    let alpha_cut = scan::alpha_cut(&f.tokens)
        .into_iter()
        .chain(tested)
        .reduce(f32::max);
    let mut images = images;
    mark_atomic(&vertex, &mut images);
    mark_atomic(&fragment, &mut images);
    Ok(Program {
        notes,
        varyings: locations
            .iter()
            .map(|(name, (location, _))| (name.clone(), *location))
            .collect(),
        interface: Interface {
            uniform_size,
            initial_values,
            uniforms,
            samplers,
            outputs,
            draw,
            alpha_cut,
            images,
            buffers: v.buffers.union(&f.buffers).copied().collect(),
            prepass_uv,
        },
        vertex,
        fragment,
    })
}

/// GLSL: `test` applied to output 0, a statement of `main`.
fn alpha_test(test: Option<AlphaTest>) -> String {
    match test {
        None => String::new(),
        Some(AlphaTest { op: "false", .. }) => "    discard;\n".to_owned(),
        Some(AlphaTest { op, reference }) => {
            format!("    if (!(hz_out0.a {op} {reference:?})) {{ discard; }}\n")
        }
    }
}

/// `hz_vertex_reruns` as a gbuffers vertex stage's header declares it, and as it is for a
/// stage that writes an image or a buffer (`GbuffersInputs::after`).
const RUNS_AGAIN: &str = "const bool hz_vertex_reruns = true;";
const RUNS_ONCE: &str = "const bool hz_vertex_reruns = false;";

/// Whether `module` writes an image or a buffer anywhere: an image store or atomic, an atomic,
/// or a store into a global of the storage address space (through any member or index).
fn writes_storage(module: &naga::Module) -> bool {
    use naga::{Expression as E, Statement as S};
    fn storage(module: &naga::Module, f: &naga::Function, mut e: naga::Handle<E>) -> bool {
        loop {
            match f.expressions[e] {
                E::Access { base, .. } | E::AccessIndex { base, .. } => e = base,
                E::GlobalVariable(g) => {
                    return matches!(
                        module.global_variables[g].space,
                        naga::AddressSpace::Storage { .. }
                    );
                }
                _ => return false,
            }
        }
    }
    fn block(module: &naga::Module, f: &naga::Function, b: &naga::Block) -> bool {
        b.iter().any(|s| match s {
            S::ImageStore { .. } | S::ImageAtomic { .. } | S::Atomic { .. } => true,
            S::Store { pointer, .. } => storage(module, f, *pointer),
            S::CooperativeStore { target, .. } => storage(module, f, *target),
            S::Block(b) => block(module, f, b),
            S::If { accept, reject, .. } => block(module, f, accept) || block(module, f, reject),
            S::Switch { cases, .. } => cases.iter().any(|c| block(module, f, &c.body)),
            S::Loop {
                body, continuing, ..
            } => block(module, f, body) || block(module, f, continuing),
            _ => false,
        })
    }
    (module.functions.iter().map(|(_, f)| f))
        .chain(module.entry_points.iter().map(|e| &e.function))
        .any(|f| block(module, f, &f.body))
}

/// Images an atomic function uses (naga gave them atomic access) are bound for atomics.
fn mark_atomic(module: &naga::Module, images: &mut [Image]) {
    for (_, g) in module.global_variables.iter() {
        let naga::TypeInner::Image {
            class: naga::ImageClass::Storage { access, .. },
            ..
        } = module.types[g.ty].inner
        else {
            continue;
        };
        if let Some(b) = &g.binding
            && access.contains(naga::StorageAccess::ATOMIC)
            && let Some(i) = images.iter_mut().find(|i| i.binding == b.binding)
        {
            i.access = "atomic".into();
        }
    }
}

/// The images of `stages`, by name, bound after `samplers` samplers.
fn bind_images(stages: [&Stage; 2], samplers: usize) -> Vec<Image> {
    let mut images: BTreeMap<String, scan::ImageDecl> = BTreeMap::new();
    for stage in stages {
        for i in &stage.images {
            images.entry(i.name.clone()).or_insert_with(|| i.clone());
        }
    }
    images
        .into_values()
        .enumerate()
        .map(|(k, i)| Image {
            name: i.name,
            ty: i.ty,
            format: i.format,
            access: i.access,
            binding: 1 + 2 * samplers as u32 + k as u32,
            before: None,
        })
        .collect()
}

/// `#version 450`, the uniform block at binding 0, each sampler as a texture and a sampler
/// object, and the images.
fn resources(
    uniforms: &BTreeMap<String, String>,
    samplers: &[Sampler],
    images: &[Image],
) -> String {
    let mut h = String::from("#version 450\n");
    h.push_str("layout(set = 0, binding = 0) uniform HzUniforms { vec4 hz_target; vec4 hz_fog_color; vec4 hz_fog; vec4 hz_depth_linear;");
    for (name, ty) in uniforms {
        match ty.as_str() {
            "bool" => write!(h, " int hz_bool_{name};"),
            _ => match ty.split_once('[') {
                Some((base, size)) => write!(h, " {base} {name}[{size};"),
                None => write!(h, " {ty} {name};"),
            },
        }
        .unwrap();
    }
    h.push_str(" };\n");
    for s in samplers {
        let (texture, sampler) = split_sampler(&s.ty);
        writeln!(
            h,
            "layout(set = 0, binding = {}) uniform {texture} {}; layout(set = 0, binding = {}) uniform {sampler} hz_s_{};",
            s.binding, s.name, s.binding + 1, s.name
        )
        .unwrap();
    }
    for i in images {
        writeln!(
            h,
            "layout(set = 0, binding = {}, {}) uniform {} {} {};",
            i.binding, i.format, i.access, i.ty, i.name
        )
        .unwrap();
    }
    h
}

/// Translates a compute program (`.csh`), refusing preparation rewrites that invalidate its map.
pub fn translate_compute(compute: &Preprocessed) -> Result<ComputeProgram, Vec<Error>> {
    translate_compute_with(compute, None)
}

/// [`translate_compute`] for a program dispatched as `indirect` says, when it is `Some`: its
/// `workGroups` is not what runs, so it is not folded into a dispatch wgpu takes (that would
/// fix `gl_NumWorkGroups` and `gl_WorkGroupID` to its counts).
pub(crate) fn translate_compute_with(
    compute: &Preprocessed,
    indirect: Option<crate::post::Indirect>,
) -> Result<ComputeProgram, Vec<Error>> {
    let named = anonymous_structs::name(compute.code());
    let named = shadowed_types::rename(named.as_deref().unwrap_or(compute.code())).or(named);
    let named = named
        .map(|code| compute.with_code("anonymous struct naming", code))
        .transpose()
        .map_err(|error| vec![error])?;
    let compute = named.as_ref().unwrap_or(compute);
    let split = atomic_vectors::rewrite(compute).map_err(|error| vec![error])?;
    let compute = split.as_ref().unwrap_or(compute);
    let (bools, bool_errors) = buffer_bools::rewrite(compute);
    let compute = bools.as_ref().unwrap_or(compute);
    let mut c = Stage::scan(compute, ShaderStage::Compute);
    let mut errors = std::mem::take(&mut c.errors);
    errors.extend(bool_errors);
    let mut uniforms: BTreeMap<String, String> = BTreeMap::new();
    for (name, ty, _) in &c.uniforms {
        uniforms.insert(name.clone(), ty.clone());
    }
    let samplers: Vec<Sampler> = c
        .samplers
        .iter()
        .map(|(name, ty)| (name, ty))
        .collect::<BTreeMap<_, _>>()
        .into_iter()
        .enumerate()
        .map(|(i, (name, ty))| Sampler {
            name: name.clone(),
            ty: ty.clone(),
            binding: 1 + 2 * i as u32,
        })
        .collect();
    let mut images = bind_images([&c, &c], samplers.len());
    // `workGroups` is an ivec3, `workGroupsRender` a vec2 (a third number, the depth of a 2D
    // render, is taken as 1); anything else is not understood rather than guessed. A shader
    // read indirectly runs neither, so neither is read or checked.
    let mut sizes = |name: &str, counts: &[usize]| {
        if indirect.is_some() {
            return None;
        }
        let v = constant(&c, name)?;
        if !counts.contains(&v.len()) {
            errors.push(Error::new(
                compute.file(),
                0,
                format!("`{name}` must have {counts:?} numbers, not {}", v.len()),
            ));
            return None;
        }
        Some(v)
    };
    let mut work_groups =
        sizes("workGroups", &[3]).map(|v| [v[0] as u32, v[1] as u32, v[2] as u32]);
    let work_groups_render =
        sizes("workGroupsRender", &[2, 3]).map_or([1.0, 1.0], |v| [v[0] as f32, v[1] as f32]);
    let code = c.rewrite(&samplers, &uniforms);
    let mut folded = None;
    let code = match work_groups.map(|g| fold_work_groups(&code, g)) {
        Some(Ok(Some((code, fold)))) => {
            work_groups = Some(fold.dispatch);
            folded = Some(fold);
            code
        }
        Some(Err(message)) => {
            errors.push(Error::new(compute.file(), 0, message));
            code
        }
        _ => code,
    };
    let code = work_group_size(&code).unwrap_or_else(|message| {
        errors.push(Error::new(compute.file(), 0, message));
        code
    });
    let code = ordering::barriers_after_atomics(&code).unwrap_or(code);
    let declared: Vec<(String, bool)> = c
        .images
        .iter()
        .map(|i| (i.name.clone(), i.coherent))
        .collect();
    let before = ordering::snapshots(&code, &declared);
    let code = ordering::read_before(&code, &before);
    for name in before {
        let image = images.iter().find(|i| i.name == name).expect("declared");
        let copy = Image {
            name: ordering::before_name(&name),
            ty: image.ty.clone(),
            format: image.format.clone(),
            access: String::new(),
            binding: 1 + 2 * samplers.len() as u32 + images.len() as u32,
            before: Some(name),
        };
        images.push(copy);
    }
    let mut main = String::from("\nvoid main() {\n");
    if let Some(fold) = &folded {
        main.push_str(&fold.unfold());
    }
    main.push_str(
        "    hz_Fog = hz_FogParameters(hz_fog_color, hz_fog.x, hz_fog.y, hz_fog.z, hz_fog.w);\n",
    );
    for name in &c.inits {
        writeln!(main, "    {name} = hz_init_{name}();").unwrap();
    }
    main.push_str("    hz_main();\n}\n");
    let mut header = resources(&uniforms, &samplers, &images) + &c.prelude();
    if folded.is_some() {
        header.push_str("uvec3 hz_WorkGroupID;\n");
    }
    let code = format!("{code}{main}");
    if !errors.is_empty() {
        return Err(errors);
    }
    // A compute stage has no location-bound interface, so no device limit of it applies.
    let limits = crate::DEVICELESS_INTERFACE_LIMITS;
    let module = compile(&c, &header, &code, limits).map_err(|e| {
        errors.extend(e);
        std::mem::take(&mut errors)
    })?;
    let (uniform_size, members) = block_layout(&module);
    let (initial_values, notes) = defaults::merge([(&c, &module)])?;
    let mut interface = Interface {
        uniform_size,
        initial_values,
        uniforms: members
            .into_iter()
            .filter_map(|(member, offset, size)| {
                let name = member
                    .strip_prefix("hz_bool_")
                    .unwrap_or(&member)
                    .to_owned();
                let ty = if name.starts_with("hz_") {
                    "vec4".to_owned()
                } else {
                    uniforms.get(&name)?.clone()
                };
                Some(Uniform {
                    name,
                    ty,
                    offset,
                    size,
                })
            })
            .collect(),
        samplers,
        outputs: Vec::new(),
        draw: false,
        alpha_cut: None,
        images,
        buffers: c.buffers.iter().copied().collect(),
        prepass_uv: None,
    };
    mark_atomic(&module, &mut interface.images);
    Ok(ComputeProgram {
        notes,
        module,
        interface,
        work_groups,
        work_groups_render,
        indirect,
    })
}

/// The most work groups wgpu dispatches along one dimension (WebGPU's
/// `maxComputeWorkgroupsPerDimension`, which wgpu's Metal backend reports too).
pub const MAX_WORK_GROUPS_PER_DIMENSION: u32 = 65_535;

/// A `workGroups` over [`MAX_WORK_GROUPS_PER_DIMENSION`] in some dimension, run as the same
/// number of groups in the shape `dispatch`.
#[derive(Debug, PartialEq)]
struct Fold {
    groups: [u32; 3],
    dispatch: [u32; 3],
}

impl Fold {
    /// The start of `main`: the group's place in `groups`, from its linear index in `dispatch`.
    fn unfold(&self) -> String {
        let ([x, y, _], [a, b, _]) = (self.groups, self.dispatch);
        format!(
            "    uint hz_group = gl_WorkGroupID.x + {a}u * (gl_WorkGroupID.y + {b}u * gl_WorkGroupID.z);\n    \
             hz_WorkGroupID = uvec3(hz_group % {x}u, hz_group / {x}u % {y}u, hz_group / {}u);\n",
            x * y
        )
    }
}

/// `code` for a dispatch of `groups` laid out as a [`Fold`] when a dimension is over the limit:
/// `gl_WorkGroupID`, `gl_GlobalInvocationID` and `gl_NumWorkGroups` read what they would in
/// `groups`. The shape uses every group exactly, so no group returns early before a `barrier()`.
fn fold_work_groups(code: &str, groups: [u32; 3]) -> Result<Option<(String, Fold)>, String> {
    if groups.iter().all(|&n| n <= MAX_WORK_GROUPS_PER_DIMENSION) {
        return Ok(None);
    }
    let too_many = || {
        format!(
            "`workGroups` {groups:?} can't be dispatched: no shape of at most \
                 {MAX_WORK_GROUPS_PER_DIMENSION} per dimension holds them"
        )
    };
    let total = groups
        .iter()
        .try_fold(1u32, |t, &n| t.checked_mul(n))
        .ok_or_else(too_many)?;
    let divisor = |n: u32| {
        (1..=n.min(MAX_WORK_GROUPS_PER_DIMENSION))
            .rev()
            .find(|d| n.is_multiple_of(*d))
            .unwrap_or(1)
    };
    let a = divisor(total);
    let b = divisor(total / a);
    let c = total / a / b;
    if c > MAX_WORK_GROUPS_PER_DIMENSION {
        return Err(too_many());
    }
    let [x, y, z] = groups;
    let mut tokens: Vec<String> = crate::macros::lex(code)
        .into_iter()
        .map(str::to_owned)
        .collect();
    for t in &mut tokens {
        match t.as_str() {
            "gl_WorkGroupID" => *t = "hz_WorkGroupID".to_owned(),
            "gl_GlobalInvocationID" => {
                *t = "(hz_WorkGroupID * gl_WorkGroupSize + gl_LocalInvocationID)".to_owned()
            }
            "gl_NumWorkGroups" => *t = format!("uvec3({x}u, {y}u, {z}u)"),
            _ => {}
        }
    }
    Ok(Some((
        tokens.concat(),
        Fold {
            groups,
            dispatch: [a, b, c],
        },
    )))
}

/// `code` with `gl_WorkGroupSize` written as the constant its `layout(local_size_*)` declares:
/// GLSL defines it so, and naga's HLSL writer has no such built-in.
fn work_group_size(code: &str) -> Result<String, String> {
    let mut tokens: Vec<String> = crate::macros::lex(code)
        .into_iter()
        .map(str::to_owned)
        .collect();
    let mut sizes = [1u32; 3];
    let axes = ["local_size_x", "local_size_y", "local_size_z"];
    let sig: Vec<usize> = (0..tokens.len())
        .filter(|&i| scan::significant(&tokens[i]))
        .collect();
    for (k, &at) in sig.iter().enumerate() {
        let Some(axis) = axes.iter().position(|a| tokens[at] == *a) else {
            continue;
        };
        if sig.get(k + 1).is_none_or(|&e| tokens[e] != "=") {
            continue;
        }
        // The size's expression runs to the `,` or `)` that ends the qualifier.
        let mut depth = 0usize;
        let expr: Vec<usize> = sig[k + 2..]
            .iter()
            .copied()
            .take_while(|&i| match tokens[i].as_str() {
                "(" => {
                    depth += 1;
                    true
                }
                ")" if depth > 0 => {
                    depth -= 1;
                    true
                }
                "," | ")" if depth == 0 => false,
                _ => true,
            })
            .collect();
        let words: Vec<&str> = expr.iter().map(|&i| tokens[i].as_str()).collect();
        let size = ConstantSize::eval(&words)
            .ok_or_else(|| format!("`{}` is not a size Sunrise can work out", axes[axis]))?;
        sizes[axis] = size;
        // naga takes a number there: the expression becomes its value.
        if let (Some(&first), Some(&last)) = (expr.first(), expr.last()) {
            tokens[first] = size.to_string();
            for t in &mut tokens[first + 1..=last] {
                t.retain(|c| c == '\n');
            }
        }
    }
    let value = format!("uvec3({}u, {}u, {}u)", sizes[0], sizes[1], sizes[2]);
    for t in &mut tokens {
        if t == "gl_WorkGroupSize" {
            *t = value.clone();
        }
    }
    Ok(tokens.concat())
}

/// A layout qualifier's value (a work group size, an output's location or component) given as
/// an integer constant expression (GLSL 4.60, 4.4 and 4.4.1): integer literals (decimal, hex or
/// octal, `u` or not, 4.1.3), `+ - * / %`, brackets, `min`, `max` and
/// `gl_MaxComputeWorkGroupSize`, the minimum GLSL requires (`ivec3(1024, 1024, 64)`, 7.3); the
/// translation knows no device. Its recursive evaluation has the same depth limit as naga's
/// GLSL frontend.
struct ConstantSize<'w> {
    words: &'w [&'w str],
    at: usize,
    depth: u32,
}

impl<'w> ConstantSize<'w> {
    fn eval(words: &'w [&'w str]) -> Option<u32> {
        Self::value(words).and_then(|v| u32::try_from(v).ok())
    }

    /// The expression's value, whatever its range.
    fn value(words: &'w [&'w str]) -> Option<i64> {
        let mut p = Self {
            words,
            at: 0,
            depth: 0,
        };
        let v = p.sum()?;
        (p.at == words.len()).then_some(v)
    }

    fn enter<T>(&mut self, f: impl FnOnce(&mut Self) -> Option<T>) -> Option<T> {
        self.depth += 1;
        if self.depth > naga::front::glsl::MAX_RECURSION_DEPTH {
            self.depth -= 1;
            return None;
        }
        let out = f(self);
        self.depth -= 1;
        out
    }

    fn peek(&self) -> Option<&'w str> {
        self.words.get(self.at).copied()
    }

    fn eat(&mut self, word: &str) -> bool {
        let found = self.peek() == Some(word);
        self.at += usize::from(found);
        found
    }

    fn sum(&mut self) -> Option<i64> {
        let mut v = self.product()?;
        loop {
            if self.eat("+") {
                v = v.checked_add(self.product()?)?;
            } else if self.eat("-") {
                v = v.checked_sub(self.product()?)?;
            } else {
                return Some(v);
            }
        }
    }

    fn product(&mut self) -> Option<i64> {
        let mut v = self.unary()?;
        loop {
            if self.eat("*") {
                v = v.checked_mul(self.unary()?)?;
            } else if self.eat("/") {
                v = v.checked_div(self.unary()?)?;
            } else if self.eat("%") {
                v = v.checked_rem(self.unary()?)?;
            } else {
                return Some(v);
            }
        }
    }

    fn unary(&mut self) -> Option<i64> {
        if self.eat("-") {
            return self.enter(Self::unary)?.checked_neg();
        }
        if self.eat("+") {
            return self.enter(Self::unary);
        }
        if self.eat("(") {
            let v = self.enter(Self::sum)?;
            return self.eat(")").then_some(v);
        }
        let word = self.peek()?;
        self.at += 1;
        match word {
            "min" | "max" => {
                if !self.eat("(") {
                    return None;
                }
                let a = self.enter(Self::sum)?;
                if !self.eat(",") {
                    return None;
                }
                let b = self.enter(Self::sum)?;
                if !self.eat(")") {
                    return None;
                }
                Some(if word == "min" { a.min(b) } else { a.max(b) })
            }
            "gl_MaxComputeWorkGroupSize" => {
                if !self.eat(".") {
                    return None;
                }
                let axis = self.peek()?;
                self.at += 1;
                match axis {
                    "x" => Some(1024),
                    "y" => Some(1024),
                    "z" => Some(64),
                    _ => None,
                }
            }
            // GLSL's literal (hex, octal); one whose digits don't fit its radix (`08`, `018u`)
            // is read as decimal, as before octal was read.
            number => crate::condition::int_literal(number)
                .ok()
                .or_else(|| number.trim_end_matches(['u', 'U']).parse().ok()),
        }
    }
}

/// The numbers of a constant's constructor, `const ivec3 name = ivec3(1, 2, 3);` → 1, 2, 3.
fn constant(stage: &Stage, name: &str) -> Option<Vec<f64>> {
    let at = stage.tokens.iter().position(|&t| t == name)?;
    let rest = &stage.tokens[at + 1..];
    if rest.iter().find(|t| scan::significant(t)) != Some(&"=") {
        return None;
    }
    let end = rest.iter().position(|&t| t == ";")?;
    let mut values: Vec<f64> = rest[..end]
        .iter()
        .filter_map(|t| t.trim_end_matches(['u', 'U', 'f', 'F']).parse().ok())
        .collect();
    if values.len() == 1 && values[0] >= 0.0 {
        // A vector constructor with one scalar fills every component (GLSL 5.4.2).
        // Only splat a literal; collecting a number out of an expression loses its operators.
        let words: Vec<_> = rest[..end]
            .iter()
            .copied()
            .filter(|t| scan::significant(t))
            .collect();
        let count = match words.as_slice() {
            ["=", "ivec2" | "uvec2" | "vec2", "(", _, ")"] => 2,
            ["=", "ivec3" | "uvec3" | "vec3", "(", _, ")"] => 3,
            _ => 1,
        };
        values.resize(count, values[0]);
    }
    Some(values)
}

/// The name of a pack's own fragment output (`layout(location = 0) out vec4 color;`) when it
/// holds floats that `hz_finite` takes: not integers, not arrays.
fn float_output(decl: &str) -> Option<String> {
    let mut words = decl.trim_end_matches(';').split_whitespace().rev();
    let name = words.next()?;
    let ty = words.next()?;
    let plain = is_ident(name) && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    (matches!(ty, "float" | "vec2" | "vec3" | "vec4") && plain).then(|| name.to_owned())
}

/// `sampler2DShadow` → (`texture2D`, `samplerShadow`); `isampler3D` → (`itexture3D`, `sampler`).
pub(super) fn split_sampler(ty: &str) -> (String, &'static str) {
    let shadow = ty.ends_with("Shadow");
    let base = ty
        .trim_end_matches("Shadow")
        .replacen("sampler", "texture", 1);
    (base, if shadow { "samplerShadow" } else { "sampler" })
}

/// Parses and validates one stage, `header` (ours, its first lines) then `code` (the pack's,
/// rewritten, then our `main`), through `sunrise_glsl::compile_stage`; errors at the pack's files
/// and lines. The pack's own rewrites run first, on the whole stage: image parameters, integer
/// bounds and array constructors. On a thread with a large stack ([`guard::guarded`]), as naga
/// recurses over the shape of the source.
fn compile(
    stage: &Stage,
    header: &str,
    code: &str,
    limits: InterfaceLimits,
) -> Result<naga::Module, Vec<Error>> {
    guard::guarded(|| compile_here(stage, header, code, limits))
        .unwrap_or_else(|message| Err(vec![Error::new(stage.pp.file(), 1, message)]))
}

fn compile_here(
    stage: &Stage,
    header: &str,
    code: &str,
    limits: InterfaceLimits,
) -> Result<naga::Module, Vec<Error>> {
    let header_lines = header.lines().count();
    // Check the stage size before and after rewrites that can read or grow it before naga parses it.
    let refused = |text: &str| {
        let (at, message) = guard::refusal_within(text, crate::preprocess::MAX_STAGE_BYTES)?;
        let line = at.map_or(0, |at| text[..at].matches('\n').count());
        Some(vec![match line.checked_sub(header_lines) {
            Some(line) if at.is_some() => stage.pp.error_at_line(line, message),
            // The whole stage, or Sunrise's own header: the stage's file.
            _ => Error::new(stage.pp.file(), 0, message),
        }])
    };
    let whole = format!("{header}{code}");
    if let Some(errors) = refused(&whole) {
        return Err(errors);
    }
    let specialized = image_parameters::rewrite(&whole)
        .map_err(|message| vec![Error::new(stage.pp.file(), 1, message)])?;
    let text = integer_bounds::rewrite(&array_constructors::rewrite(&specialized));
    if let Some(errors) = refused(&text) {
        return Err(errors);
    }
    // The rewrites keep every line where it is: the header is the text's first `header_lines`.
    let code_start = match header_lines.checked_sub(1) {
        Some(last) => (text.match_indices('\n').nth(last)).map_or(text.len(), |(at, _)| at + 1),
        None => 0,
    };
    let locate = |line: usize| match line
        .checked_sub(header_lines)
        .and_then(|l| stage.pp.origin_at(l))
    {
        Some((file, line)) => sunrise_glsl::Location {
            file: file.to_owned(),
            line,
        },
        None => sunrise_glsl::Location {
            file: "<sunrise>".into(),
            line: line as u32 + 1,
        },
    };
    sunrise_glsl::compile_stage(
        &sunrise_glsl::Source {
            stage: stage.kind,
            header: &text[..code_start],
            code: &text[code_start..],
            locate: &locate,
        },
        // The pack's buffer blocks are in set 4 already: the scanner writes it into their
        // layout (`Stage::buffer_block`). Nothing else the pack declares is moved.
        &sunrise_glsl::BindingMap::new(),
        limits,
    )
}

/// The uniform block's size and its named members' offsets and sizes, from naga's layout.
fn block_layout(module: &naga::Module) -> (u32, Vec<(String, u32, u32)>) {
    for (_, var) in module.global_variables.iter() {
        let frame = var
            .binding
            .as_ref()
            .is_some_and(|b| b.group == 0 && b.binding == 0);
        if var.space != naga::AddressSpace::Uniform || !frame {
            continue;
        }
        if let naga::TypeInner::Struct { members, span } = &module.types[var.ty].inner {
            let members = members
                .iter()
                .filter_map(|m| {
                    let name = m.name.clone()?;
                    let size = module.types[m.ty].inner.size(module.to_ctx());
                    Some((name, m.offset, size))
                })
                .collect();
            return (*span, members);
        }
    }
    (16, vec![("hz_target".into(), 0, 16)])
}

#[cfg(test)]
mod tests {
    use super::*;
    use naga::valid::{Capabilities, ValidationFlags, Validator};

    /// A gbuffers program whose fragment stage writes `float(<name>)` after `decl`.
    fn item_program(
        program: &str,
        decl: &str,
        name: &str,
        game: &GbuffersInputs,
    ) -> Result<Program, Vec<Error>> {
        let vsh = "#version 330 compatibility\nvoid main() { gl_Position = ftransform(); }\n";
        let fsh = format!(
            "#version 330 compatibility\n{decl}\nlayout(location = 0) out vec4 c;\n\
             void main() {{ c = vec4(float({name})); }}\n"
        );
        let (v, f) = (format!("{program}.vsh"), format!("{program}.fsh"));
        let files = [
            (format!("shaders/{v}"), vsh.to_owned()),
            (format!("shaders/{f}"), fsh),
        ];
        let files: Vec<(&str, &str)> = files
            .iter()
            .map(|(a, b)| (a.as_str(), b.as_str()))
            .collect();
        let pack = Pack::from_zip_bytes("P.zip", zip(&files)).unwrap();
        let m = Macros::standard();
        translate_gbuffers(
            &preprocess(&pack, &v, &m),
            &preprocess(&pack, &f, &m),
            Target::Buffers,
            game,
            InterfaceLimits::WGPU_DEFAULT,
        )
    }

    /// `with_declaration` puts the water mask's sampler after `#version`; an error on a later
    /// line still names the pack's line (an inserted line used to be left out of `lines`, so
    /// the error moved one line up).
    #[test]
    fn an_error_after_an_inserted_declaration_names_the_packs_line() {
        let game = GbuffersInputs {
            water_mask: true,
            ..item_game()
        };
        let Err(errors) = item_program(
            "gbuffers_basic",
            "layout(location = 1, component = 4) out float x;",
            "x",
            &game,
        ) else {
            panic!("a component past the location's four is refused");
        };
        assert!(
            errors
                .iter()
                .any(|e| e.file.ends_with("gbuffers_basic.fsh") && e.line == 2),
            "{errors:?}"
        );
    }

    fn item_game() -> GbuffersInputs {
        GbuffersInputs {
            declarations: "layout(location = 0) in vec3 game_pos;".into(),
            body: "    hz_Vertex = vec4(game_pos, 1.0);\n".into(),
            ..Default::default()
        }
    }

    /// `currentRenderedItemId` is set per draw, in `HzDraw`, as `entityId` is.
    #[test]
    fn the_rendered_item_id_is_a_per_draw_value() {
        let decl = "uniform int currentRenderedItemId;";
        let p = item_program("gbuffers_hand", decl, "currentRenderedItemId", &item_game())
            .unwrap_or_else(|e| panic!("{e:?}"));
        let names: Vec<&str> = p
            .interface
            .uniforms
            .iter()
            .map(|u| u.name.as_str())
            .collect();
        assert!(
            p.interface.draw && !names.contains(&"currentRenderedItemId"),
            "{names:?}"
        );
    }

    /// The hand's programs may read `currentRenderedItemId` without declaring it, as Iris lets
    /// them; terrain's may not, nor a longer name that begins with it.
    #[test]
    fn the_hand_may_read_the_rendered_item_id_undeclared() {
        let hand = GbuffersInputs {
            item_id_declared: true,
            ..item_game()
        };
        let p = item_program("gbuffers_hand", "", "currentRenderedItemId", &hand)
            .unwrap_or_else(|e| panic!("{e:?}"));
        assert!(p.interface.draw);
        assert!(
            item_program(
                "gbuffers_terrain",
                "",
                "currentRenderedItemId",
                &item_game()
            )
            .is_err()
        );
        let longer = "uniform int currentRenderedItemId2;";
        let p = item_program("gbuffers_hand", longer, "currentRenderedItemId2", &hand)
            .unwrap_or_else(|e| panic!("{e:?}"));
        assert!(!p.interface.draw);
    }

    /// A stage the translation makes longer than the guard's byte cap is refused at the pack's
    /// stage file, not at a line of Sunrise's own header (`<sunrise>`).
    #[test]
    fn an_oversize_stage_is_refused_at_its_file() {
        let pad = format!(
            "const float {} = 1.0;",
            "a".repeat(crate::preprocess::MAX_STAGE_BYTES - 512)
        );
        let Err(errors) = item_program("gbuffers_hand", &pad, "1.0", &item_game()) else {
            panic!("translated");
        };
        let at: Vec<(&str, u32)> = errors.iter().map(|e| (e.file.as_str(), e.line)).collect();
        assert_eq!(at, [("gbuffers_hand.fsh", 0)]);
    }

    /// Work-group sizes are evaluated before the stage is compiled. Both parenthesized and unary
    /// expressions far past the nesting limit are refused on a small stack.
    #[test]
    fn a_work_group_size_nested_too_deep_is_refused() {
        let sizes = std::thread::Builder::new()
            .stack_size(2 << 20)
            .spawn(|| {
                [
                    format!("{}8{}", "(".repeat(100_000), ")".repeat(100_000)),
                    format!("{}8", "- ".repeat(100_000)),
                ]
                .map(|size| work_group_size(&format!("layout(local_size_x = {size}) in;\n")))
            })
            .unwrap()
            .join()
            .unwrap();
        for size in sizes {
            assert!(size.is_err());
        }
    }

    #[test]
    fn compute_dispatch_splats_absolute_vector_constants() {
        for (declaration, expected) in [
            ("const ivec3 workGroups = ivec3(1);", [1, 1, 1]),
            ("const ivec3 workGroups = ivec3(2);", [2, 2, 2]),
            ("const ivec3 workGroups = ivec3(2, 3, 4);", [2, 3, 4]),
        ] {
            let source = format!(
                "#version 430\nlayout(local_size_x=1) in;\n{declaration}\nvoid main(){{}}\n"
            );
            let pack =
                Pack::from_zip_bytes("dispatch.zip", zip(&[("shaders/composite.csh", &source)]))
                    .unwrap();
            let program =
                translate_compute(&preprocess(&pack, "composite.csh", &Macros::standard()))
                    .unwrap_or_else(|errors| panic!("{declaration}: {errors:?}"));
            assert_eq!(program.work_groups, Some(expected), "{declaration}");
            assert_eq!(program.work_groups_render, [1.0, 1.0]);
        }
    }

    #[test]
    fn compute_dispatch_splats_relative_vector_constants() {
        for (declaration, expected) in [
            ("const vec2 workGroupsRender = vec2(0.5);", [0.5, 0.5]),
            ("const vec3 workGroupsRender = vec3(0.25);", [0.25, 0.25]),
            (
                "const vec2 workGroupsRender = vec2(0.25, 0.75);",
                [0.25, 0.75],
            ),
            ("", [1.0, 1.0]),
        ] {
            let source = format!(
                "#version 430\nlayout(local_size_x=1) in;\n{declaration}\nvoid main(){{}}\n"
            );
            let pack =
                Pack::from_zip_bytes("dispatch.zip", zip(&[("shaders/composite.csh", &source)]))
                    .unwrap();
            let program =
                translate_compute(&preprocess(&pack, "composite.csh", &Macros::standard()))
                    .unwrap_or_else(|errors| panic!("{declaration}: {errors:?}"));
            assert_eq!(program.work_groups_render, expected, "{declaration}");
            assert_eq!(program.work_groups, None);
        }
    }

    /// A gbuffers vertex stage, and the game's `body`, read the vertex they run for from
    /// `hz_vertex_index`, which the game's `after` may set to another vertex: only our `main`
    /// reads the invocation's own index.
    #[test]
    fn a_vertex_stage_and_the_body_read_the_vertex_index_ours_sets() {
        let files = [
            (
                "shaders/gbuffers_line.vsh",
                "#version 430\nout float side;\nvoid main() {\n    \
                 side = float(gl_VertexID % 2) + float(gl_VertexIndex);\n    \
                 gl_Position = ftransform();\n}\n",
            ),
            (
                "shaders/gbuffers_line.fsh",
                "#version 430\nin float side;\nvoid main() { gl_FragData[0] = vec4(side); }",
            ),
        ];
        let pack = Pack::from_zip_bytes("line-index.zip", zip(&files)).unwrap();
        let macros = Macros::standard();
        let vertex = preprocess(&pack, "gbuffers_line.vsh", &macros);
        let fragment = preprocess(&pack, "gbuffers_line.fsh", &macros);
        let inputs = GbuffersInputs {
            body: "hz_Vertex = vec4(0.25, 0.5, -2.0, float(gl_VertexIndex));".into(),
            ..Default::default()
        };
        let program = translate_gbuffers(
            &vertex,
            &fragment,
            Target::Buffers,
            &inputs,
            InterfaceLimits::WGPU_DEFAULT,
        )
        .unwrap_or_else(|e| panic!("{e:?}"));
        let module = &program.vertex;
        let reads = |f: &naga::Function, name: &str| {
            f.expressions.iter().any(|(_, e)| match *e {
                naga::Expression::GlobalVariable(g) => {
                    module.global_variables[g].name.as_deref() == Some(name)
                }
                _ => false,
            })
        };
        let named = |name: &str| {
            let (_, f) = (module.functions.iter())
                .find(|(_, f)| f.name.as_deref() == Some(name))
                .unwrap_or_else(|| panic!("{name}"));
            f
        };
        for name in ["hz_vertex", "hz_main"] {
            assert!(reads(named(name), "hz_vertex_index"), "{name}");
            assert!(!reads(named(name), "gl_VertexIndex"), "{name}");
        }
    }

    /// A gbuffers vertex stage that writes an image or a buffer isn't run again for another
    /// vertex (`hz_vertex_reruns` is false where the game's `after` runs it again): its writes
    /// would be repeated. One that declares them and only reads them is, as is a plain one.
    /// A write counts wherever it is: through a member and an index, in a branch, a loop or a
    /// function, through an `inout` parameter, an atomic.
    #[test]
    fn a_vertex_stage_writing_images_or_buffers_is_not_run_again() {
        let reruns = |declarations: &str, write: &str| {
            let vsh = format!(
                "#version 430\n{declarations}\nvoid main() {{\n    {write}\n    \
                 gl_Position = ftransform();\n}}\n"
            );
            let files = [
                ("shaders/gbuffers_line.vsh", vsh.as_str()),
                (
                    "shaders/gbuffers_line.fsh",
                    "#version 430\nvoid main() { gl_FragData[0] = vec4(1.0); }",
                ),
            ];
            let pack = Pack::from_zip_bytes("line-reruns.zip", zip(&files)).unwrap();
            let macros = Macros::standard();
            let vertex = preprocess(&pack, "gbuffers_line.vsh", &macros);
            let fragment = preprocess(&pack, "gbuffers_line.fsh", &macros);
            let inputs = GbuffersInputs {
                body: "hz_Vertex = vec4(0.25, 0.5, -2.0, float(gl_VertexIndex));".into(),
                after: "    hz_vertex_index = 1u;\n    hz_vertex();\n".into(),
                ..Default::default()
            };
            let program = translate_gbuffers(
                &vertex,
                &fragment,
                Target::Buffers,
                &inputs,
                InterfaceLimits::WGPU_DEFAULT,
            )
            .unwrap_or_else(|e| panic!("{declarations} {write}: {e:?}"));
            let module = &program.vertex;
            let (_, constant) = (module.constants.iter())
                .find(|(_, c)| c.name.as_deref() == Some("hz_vertex_reruns"))
                .expect("hz_vertex_reruns");
            match module.global_expressions[constant.init] {
                naga::Expression::Literal(naga::Literal::Bool(b)) => b,
                ref e => panic!("{e:?}"),
            }
        };
        let image = "layout(rgba8) writeonly uniform image2D colorimg5;";
        let read_image = "layout(rgba8) readonly uniform image2D colorimg5;";
        let counter = "layout(r32ui) uniform uimage2D colorimg6;";
        let buffer = "layout(std430, binding = 0) buffer Counts { uint n; vec4 v[4]; };";
        let named = "layout(std430, binding = 0) buffer Counts { uint n; vec4 v[4]; } counts;";
        let read_only =
            "layout(std430, binding = 0) readonly buffer Counts { uint n; vec4 v[4]; };";
        assert!(reruns("", ""));
        // Declared, only read.
        assert!(reruns(
            read_image,
            "vec4 c = imageLoad(colorimg5, ivec2(0));"
        ));
        assert!(reruns(buffer, "float f = float(n) + v[1].x;"));
        assert!(reruns(read_only, "float f = float(n);"));
        // Written.
        let writes = [
            (
                image,
                "imageStore(colorimg5, ivec2(gl_VertexID, 0), vec4(1.0));",
            ),
            (counter, "imageAtomicAdd(colorimg6, ivec2(0), 1u);"),
            (buffer, "n = uint(gl_VertexID);"),
            (buffer, "v[gl_VertexID].y = 1.0;"),
            (named, "counts.v[1].y = 1.0;"),
            (buffer, "if (gl_VertexID > 2) { n = 1u; }"),
            (buffer, "for (int i = 0; i < 2; i++) { v[i] = vec4(0.0); }"),
            (buffer, "atomicAdd(n, 1u);"),
            (
                &format!("{buffer}\nvoid bump(inout uint c) {{ c += 1u; }}"),
                "bump(n);",
            ),
            (&format!("{buffer}\nvoid clear() {{ n = 0u; }}"), "clear();"),
        ];
        for (declarations, write) in writes {
            assert!(!reruns(declarations, write), "{declarations} {write}");
        }
    }

    /// A name the stage declares otherwise than as a variable is its own, and the game gives no
    /// input of that name (a second declaration would reject the stage): a buffer block's field
    /// without an instance (the stage reads it as `vaNormal`), an `out` block's member without
    /// one, a block's instance, a block's name, a struct's name. A block's field with an
    /// instance (`params.vaNormal`) doesn't declare `vaNormal`: the stage reads the game's too.
    #[test]
    fn names_a_stage_declares_are_not_given_by_the_game() {
        let program = |source: &str| {
            let files = [
                ("shaders/gbuffers_line.vsh", source),
                (
                    "shaders/gbuffers_line.fsh",
                    "#version 430\nvoid main() { gl_FragData[0] = vec4(1.0); }",
                ),
            ];
            let pack = Pack::from_zip_bytes("line-declared.zip", zip(&files)).unwrap();
            let macros = Macros::standard();
            let vertex = preprocess(&pack, "gbuffers_line.vsh", &macros);
            let fragment = preprocess(&pack, "gbuffers_line.fsh", &macros);
            let inputs = GbuffersInputs {
                body: "hz_Vertex = vec4(0.25, 0.5, -2.0, 1.0);\nhz_Normal = vec3(1.0, 0.0, 0.0);"
                    .into(),
                attributes: ["vaPosition", "vaNormal", "vaColor"]
                    .map(|n| (n.to_owned(), "hz_Vertex".to_owned()))
                    .to_vec(),
                ..Default::default()
            };
            translate_gbuffers(
                &vertex,
                &fragment,
                Target::Buffers,
                &inputs,
                InterfaceLimits::WGPU_DEFAULT,
            )
        };
        let cases = [
            (
                "layout(std430, binding = 0) buffer Params { float w; vec3 vaNormal; };",
                "vec3 n = vaNormal;",
            ),
            ("out Extra { vec3 vaNormal; };", "vaNormal = vec3(1.0);"),
            (
                "layout(std430, binding = 0) buffer Params { vec4 c; } vaColor;",
                "vec4 n = vaColor.c;",
            ),
            (
                "layout(std430, binding = 0) buffer vaColor { vec4 c; } params;",
                "vec4 n = params.c;",
            ),
            ("struct vaColor { float a; };", "vaColor n = vaColor(1.0);"),
            (
                "layout(std430, binding = 0) buffer Params { float w; vec3 vaNormal; } params;",
                "vec3 n = params.vaNormal + vaNormal;",
            ),
        ];
        for (declaration, read) in cases {
            let source = format!(
                "#version 430\n{declaration}\nvoid main() {{\n    {read}\n    \
                 gl_Position = vec4(vaPosition, 1.0);\n}}\n"
            );
            if let Err(errors) = program(&source) {
                panic!("{declaration}: {errors:?}");
            }
        }
    }

    /// A gbuffers vertex stage the game's `after` runs again starts each run with the pack's
    /// globals as the first run does: `hz_vertex()` sets each one without an initializer back
    /// to its first value, whatever its type, and each one with an initializer from it, before
    /// the pack's `main` (which reads them before writing them here), so `b`'s initializer
    /// reads `acc` at its first value. That holds for every form of declaration: beside
    /// initialized declarators (either order), with its struct's definition, or named with a
    /// later keyword (`filter`, `input`), and of an anonymous struct (named `hz_struct<n>`
    /// before the scan). A stage the game runs once doesn't.
    #[test]
    fn a_vertex_stage_run_again_starts_from_its_globals_first_values() {
        let vsh = "#version 130\nprecision highp float;\ninvariant gl_Position;\n\
                   struct Pair { float x; };\nfloat t = 0.5;\nfloat acc;\nfloat b = acc + 1.0;\n\
                   highp float u, w[2];\nfloat grid[2][3];\nfloat[2] row;\n\
                   float[2][3] cells, sample;\nPair pair;\n\
                   float lead, gain = 2.0;\nfloat bias = 2.0, tail;\n\
                   float[2] pa, pb = float[2](1.0, 2.0);\n\
                   struct Two { float x; } p, q;\nstruct Arr { float x; } ps[2], pt;\n\
                   struct One { float x; } solo;\nstruct { float x; } an, bn;\n\
                   struct Init { float x; } start = Init(0.5);\n\
                   struct filter { float x; };\nfilter f;\nfilter fi = filter(1.0);\n\
                   const int input = 2;\nfloat sized[input];\n\
                   float sizes[input] = float[2](1.0, 2.0);\n\
                   struct filter_x { float x; };\nfilter_x fx;\nconst int input2 = 2;\n\
                   float sized2[input2];\n\
                   void count() { acc += 1.0; }\nvoid main() {\n    t *= 2.0;\n    count();\n    \
                   u += 1.0;\n    w[1] += 1.0;\n    grid[1][2] += 1.0;\n    row[1] += 1.0;\n    \
                   cells[1][2] += 1.0;\n    sample[0][1] += 1.0;\n    \
                   pair.x += 1.0;\n    lead += gain;\n    tail += bias;\n    pa[1] += pb[1];\n    \
                   p.x += 1.0;\n    q.x += 1.0;\n    ps[1].x += 1.0;\n    pt.x += 1.0;\n    \
                   solo.x += 1.0;\n    an.x += 1.0;\n    bn.x += 1.0;\n    f.x += 1.0;\n    \
                   sized[1] += 1.0;\n    fx.x += 1.0;\n    sized2[1] += 1.0;\n    \
                   gl_Position = vec4(t * acc * b * u * w[1], grid[1][2] * row[1] * cells[1][2], \
                   sample[0][1] * lead * tail * pa[1] * an.x * bn.x, \
                   pair.x * p.x * q.x * ps[1].x * pt.x * solo.x * f.x * sized[1] * start.x \
                   * fi.x * sizes[1] * fx.x * sized2[1]);\n}\n";
        let files = [
            ("shaders/gbuffers_line.vsh", vsh),
            (
                "shaders/gbuffers_line.fsh",
                "#version 430\nvoid main() { gl_FragData[0] = vec4(1.0); }",
            ),
        ];
        let pack = Pack::from_zip_bytes("line-globals.zip", zip(&files)).unwrap();
        let macros = Macros::standard();
        let vertex = preprocess(&pack, "gbuffers_line.vsh", &macros);
        let fragment = preprocess(&pack, "gbuffers_line.fsh", &macros);
        // The globals `hz_vertex()` itself stores to, before it calls the pack's `main`.
        let set = |after: &str| {
            let inputs = GbuffersInputs {
                body: "hz_Vertex = vec4(0.25, 0.5, -2.0, float(gl_VertexIndex));".into(),
                after: after.into(),
                ..Default::default()
            };
            let program = translate_gbuffers(
                &vertex,
                &fragment,
                Target::Buffers,
                &inputs,
                InterfaceLimits::WGPU_DEFAULT,
            )
            .unwrap_or_else(|e| panic!("{e:?}"));
            let module = &program.vertex;
            let (_, f) = (module.functions.iter())
                .find(|(_, f)| f.name.as_deref() == Some("hz_vertex"))
                .expect("hz_vertex");
            let mut names = Vec::new();
            for statement in f.body.iter() {
                match *statement {
                    naga::Statement::Call { function, .. }
                        if module.functions[function].name.as_deref() == Some("hz_main") =>
                    {
                        break;
                    }
                    naga::Statement::Store { pointer, .. } => {
                        if let naga::Expression::GlobalVariable(g) = f.expressions[pointer] {
                            names.extend(module.global_variables[g].name.clone());
                        }
                    }
                    _ => {}
                }
            }
            names
        };
        let again = set("    hz_vertex_index = 1u;\n    hz_vertex();\n");
        let reset = [
            "acc",
            "u",
            "w",
            "grid",
            "row",
            "cells",
            "hz_kw_sample",
            "pair",
            "lead",
            "tail",
            "pa",
            "p",
            "q",
            "ps",
            "pt",
            "solo",
            "an",
            "bn",
            "f",
            "sized",
            "fx",
            "sized2",
        ];
        let initialized = ["t", "b", "gain", "bias", "pb", "start", "fi", "sizes"];
        for name in reset.iter().chain(&initialized) {
            assert!(again.iter().any(|n| n == name), "{name}: {again:?}");
        }
        // `b`'s initializer reads `acc` set back.
        let at = |name: &str| again.iter().position(|n| n == name);
        assert!(at("acc") < at("b"), "{again:?}");
        let once = set("");
        for name in reset {
            assert!(!once.iter().any(|n| n == name), "{name}: {once:?}");
        }
    }

    /// A line program that reads the game's `vaPosition` and `vaNormal` without declaring them
    /// (Complementary Reimagined r5.9.3's `gbuffers_line`, a `#version 130` stage) gets them,
    /// as it does `projectionMatrix`; one that declares them, or a global of that name, keeps
    /// its own.
    #[test]
    fn undeclared_game_attributes_are_given() {
        let program = |source: &str| {
            let files = [
                ("shaders/gbuffers_line.vsh", source),
                (
                    "shaders/gbuffers_line.fsh",
                    "#version 130\nvoid main() { gl_FragData[0] = vec4(1.0); }",
                ),
            ];
            let pack = Pack::from_zip_bytes("line-attributes.zip", zip(&files)).unwrap();
            let macros = Macros::standard();
            let vertex = preprocess(&pack, "gbuffers_line.vsh", &macros);
            let fragment = preprocess(&pack, "gbuffers_line.fsh", &macros);
            let inputs = GbuffersInputs {
                body: "hz_Vertex = vec4(0.25, 0.5, -2.0, 1.0);\nhz_Normal = vec3(1.0, 0.0, 0.0);"
                    .into(),
                attributes: vec![
                    ("vaPosition".into(), "hz_Vertex.xyz".into()),
                    ("vaNormal".into(), "hz_Normal".into()),
                ],
                ..Default::default()
            };
            translate_gbuffers(
                &vertex,
                &fragment,
                Target::Buffers,
                &inputs,
                InterfaceLimits::WGPU_DEFAULT,
            )
        };
        let reads = "void main() {\n    vec4 a = projectionMatrix * modelViewMatrix * vec4(vaPosition, 1.0);\n    \
                     vec4 b = projectionMatrix * modelViewMatrix * vec4(vaPosition + vaNormal, 1.0);\n    \
                     gl_Position = gl_VertexID % 2 == 0 ? a : b;\n}\n";
        for header in [
            "#version 130\n",
            "#version 330 core\nin vec3 vaPosition;\nin vec3 vaNormal;\n",
            "#version 130\nvec3 vaPosition = vec3(1.0);\nvec3 vaNormal = vec3(0.0);\n",
            // A struct member of the name doesn't declare it: the stage reads the game's.
            "#version 130\nstruct Sample { vec3 vaNormal; };\nSample value = Sample(vec3(0.0));\n",
        ] {
            let source = format!("{header}{reads}");
            if let Err(errors) = program(&source) {
                panic!("{header}: {errors:?}");
            }
        }
        // A declared attribute keeps its own type (here narrower than the game's), not the
        // implicit input's.
        let declared = "#version 330 core\nin vec2 vaPosition;\n\
                        void main() { gl_Position = vec4(vaPosition, 0.0, 1.0); }\n";
        if let Err(errors) = program(declared) {
            panic!("{declared}: {errors:?}");
        }
        // A name the game doesn't give stays unknown.
        let unknown = "#version 130\nvoid main() { gl_Position = vec4(vaUV0, 0.0, 1.0); }\n";
        assert!(program(unknown).is_err());
    }

    /// Each implicit input gets the type of vanilla 26.3's core-shader attribute it stands for
    /// (`in vec4 Color; in vec2 UV0; in ivec2 UV1; in ivec2 UV2; in vec3 Normal;`), as the
    /// entities, sky, weather and terrain inputs give these names too.
    #[test]
    fn implicit_inputs_have_the_core_attribute_types() {
        use naga::{ScalarKind as K, VectorSize as S};
        let vsh = "#version 130\nvoid main() {\n    \
                   gl_Position = vec4(vaPosition + vaNormal, 1.0) * vaColor.a + vec4(vaUV0, vec2(vaUV1 + vaUV2));\n\
                   gl_Position.z += mc_chunkFade;\n}\n";
        let files = [
            ("shaders/gbuffers_terrain.vsh", vsh),
            (
                "shaders/gbuffers_terrain.fsh",
                "#version 130\nvoid main() { gl_FragData[0] = vec4(1.0); }",
            ),
        ];
        let pack = Pack::from_zip_bytes("implicit-types.zip", zip(&files)).unwrap();
        let macros = Macros::standard();
        let vertex = preprocess(&pack, "gbuffers_terrain.vsh", &macros);
        let fragment = preprocess(&pack, "gbuffers_terrain.fsh", &macros);
        let given = |name: &str| (name.to_owned(), "hz_MultiTexCoord0".to_owned());
        let inputs = GbuffersInputs {
            attributes: [
                "vaPosition",
                "vaNormal",
                "vaColor",
                "vaUV0",
                "vaUV1",
                "vaUV2",
                "mc_chunkFade",
            ]
            .map(given)
            .to_vec(),
            ..Default::default()
        };
        let program = translate_gbuffers(
            &vertex,
            &fragment,
            Target::Buffers,
            &inputs,
            InterfaceLimits::WGPU_DEFAULT,
        )
        .unwrap_or_else(|e| panic!("{e:?}"));
        let module = &program.vertex;
        let ty = |name: &str| {
            let (_, global) = module
                .global_variables
                .iter()
                .find(|(_, g)| g.name.as_deref() == Some(name))
                .unwrap_or_else(|| panic!("no global {name}"));
            match module.types[global.ty].inner {
                naga::TypeInner::Scalar(s) => (None, s.kind),
                naga::TypeInner::Vector { size, scalar } => (Some(size), scalar.kind),
                ref other => panic!("{name}: {other:?}"),
            }
        };
        assert_eq!(ty("vaPosition"), (Some(S::Tri), K::Float));
        assert_eq!(ty("vaNormal"), (Some(S::Tri), K::Float));
        assert_eq!(ty("vaColor"), (Some(S::Quad), K::Float));
        assert_eq!(ty("vaUV0"), (Some(S::Bi), K::Float));
        assert_eq!(ty("vaUV1"), (Some(S::Bi), K::Sint));
        assert_eq!(ty("vaUV2"), (Some(S::Bi), K::Sint));
        assert_eq!(ty("mc_chunkFade"), (None, K::Float));
    }

    /// Core matrix state and compatibility matrix state describe the same geometry transform.
    #[test]
    fn gbuffers_core_matrices_use_frame_state() {
        for declaration in ["", "uniform mat4 projectionMatrix, modelViewMatrix;"] {
            for profile in ["330 compatibility", "330 core"] {
                let source = format!(
                    "#version {profile}\n{declaration}\nin vec3 vaPosition;\nvoid main() {{ gl_Position = projectionMatrix * modelViewMatrix * vec4(vaPosition, 1.0); }}\n"
                );
                let p = core_matrix_program(&source, false).unwrap();
                for name in ["projectionMatrix", "modelViewMatrix"] {
                    assert!(!p.interface.uniforms.iter().any(|u| u.name == name));
                }
                for name in ["gbufferProjection", "gbufferModelView"] {
                    assert!(p.interface.uniforms.iter().any(|u| u.name == name));
                }
            }
        }
    }

    /// `normalMatrix` follows the geometry's transform in a core-profile gbuffers stage and stays
    /// a uniform of the frame (zero) in a compatibility-profile one, as our #9136 probe's Iris
    /// 1.11.7 pictures show at these four `#version` lines.
    #[test]
    fn core_normal_matrix_uses_frame_state_in_the_core_profile_only() {
        for (profile, core) in [
            ("330 core", true),
            ("330", true),
            ("150", true),
            ("330 compatibility", false),
        ] {
            let source = format!(
                "#version {profile}\nuniform mat3 normalMatrix;\nin vec3 vaNormal;\nout vec3 n;\n\
                 void main() {{ n = normalMatrix * vaNormal; gl_Position = vec4(n, 1.0); }}\n"
            );
            let p = core_matrix_program(&source, false).unwrap();
            let uniform = p
                .interface
                .uniforms
                .iter()
                .any(|u| u.name == "normalMatrix");
            assert_eq!(uniform, !core, "{profile}");
        }
    }

    /// `textureMatrix` in the vertex stage is the texture matrix state, not a frame uniform the
    /// game has no value for; the fragment stage's own one keeps its slot (Iris 1.11.7 reads
    /// zero there in our probe, #9080).
    #[test]
    fn vertex_texture_matrix_is_not_a_frame_uniform() {
        let vertex = "#version 460 core\nuniform mat4 textureMatrix;\nin vec2 vaUV0;\nout vec2 uv;\n\
                      void main() { uv = mat2(textureMatrix) * vaUV0 + textureMatrix[3].xy; gl_Position = vec4(1.0); }";
        let p = core_matrix_program(vertex, false).unwrap();
        assert!(
            !p.interface
                .uniforms
                .iter()
                .any(|u| u.name == "textureMatrix")
        );
        let fragment = "#version 460 core\nuniform mat4 textureMatrix;\nout vec4 color;\n\
                        void main() { color = textureMatrix[0]; }";
        let files = [
            ("shaders/gbuffers_terrain.vsh", vertex),
            ("shaders/gbuffers_terrain.fsh", fragment),
        ];
        let pack = Pack::from_zip_bytes("texture-matrix.zip", zip(&files)).unwrap();
        let macros = Macros::standard();
        let p = translate_gbuffers(
            &preprocess(&pack, "gbuffers_terrain.vsh", &macros),
            &preprocess(&pack, "gbuffers_terrain.fsh", &macros),
            Target::Buffers,
            &GbuffersInputs::default(),
            InterfaceLimits::WGPU_DEFAULT,
        )
        .unwrap();
        assert!(
            p.interface
                .uniforms
                .iter()
                .any(|u| u.name == "textureMatrix" && u.ty == "mat4")
        );
    }

    #[test]
    fn core_matrix_aliases_preserve_authored_names_and_errors() {
        for declarations in [
            "mat4 projectionMatrix = mat4(2.0), modelViewMatrix = mat4(3.0);",
            "mat4 projectionMatrix; mat4 modelViewMatrix;",
            "const mat4 projectionMatrix = mat4(2.0), modelViewMatrix = mat4(3.0);",
            "uniform mat4 projectionMatrix, modelViewMatrix;",
        ] {
            let source = format!(
                "#version 330\n{declarations}\n\
                 struct S {{ mat4 projectionMatrix; mat4 modelViewMatrix; }};\n\
                 vec4 local(mat4 projectionMatrix, mat4 modelViewMatrix) {{\n\
                 return projectionMatrix * modelViewMatrix * vec4(1.0); }}\n\
                 void main() {{\n\
                 S s; s.projectionMatrix = mat4(1.0); s.modelViewMatrix = mat4(1.0);\n\
                 vec4 p = projectionMatrix * modelViewMatrix * vec4(1.0);\n\
                 {{ mat4 projectionMatrix = modelViewMatrix; p += projectionMatrix * vec4(1.0); }}\n\
                 for (int modelViewMatrix = 0; modelViewMatrix < 2; modelViewMatrix++) p.x += float(modelViewMatrix);\n\
                 gl_Position = p + local(s.projectionMatrix, s.modelViewMatrix); }}"
            );
            core_matrix_program(&source, false).unwrap_or_else(|e| panic!("{declarations}: {e:?}"));
        }
        core_matrix_program(
            "#version 330\nmat4 projectionMatrix() { return mat4(2.0); }\nvoid main() { gl_Position = projectionMatrix() * modelViewMatrix * vec4(1.0); }", false,
        ).unwrap();
        let unknown = core_matrix_program(
            "#version 330\nvoid main() { gl_Position = unknownMatrix * vec4(1.0); }",
            false,
        )
        .err()
        .unwrap();
        assert!(unknown.iter().any(|e| e.message.contains("unknownMatrix")));
        let shadow = core_matrix_program(
            "#version 330\nvoid main() { gl_Position = projectionMatrix * modelViewMatrix * vec4(1.0); }", true,
        ).unwrap();
        for name in ["shadowProjection", "shadowModelView"] {
            assert!(shadow.interface.uniforms.iter().any(|u| u.name == name));
        }
        // Composite shaders have their own transform; undeclared core names stay errors.
        let composite = program(
            &[
                (
                    "composite.vsh",
                    "#version 330\nvoid main() { gl_Position = projectionMatrix * vec4(1.0); }",
                ),
                (
                    "composite.fsh",
                    "#version 330\nout vec4 c; void main() { c = vec4(1.0); }",
                ),
            ],
            Target::Buffers,
        )
        .err()
        .unwrap();
        assert!(
            composite
                .iter()
                .any(|e| e.message.contains("projectionMatrix"))
        );
    }

    fn core_matrix_program(source: &str, shadow: bool) -> Result<Program, Vec<Error>> {
        let files = [
            ("shaders/gbuffers_line.vsh", source),
            (
                "shaders/gbuffers_line.fsh",
                "#version 330\nout vec4 color; void main() { color = vec4(1.0); }",
            ),
        ];
        let pack = Pack::from_zip_bytes("core-matrices.zip", zip(&files)).unwrap();
        let macros = Macros::standard();
        let vertex = preprocess(&pack, "gbuffers_line.vsh", &macros);
        let fragment = preprocess(&pack, "gbuffers_line.fsh", &macros);
        let inputs = GbuffersInputs {
            body: "hz_Vertex = vec4(0.25, 0.5, -2.0, 1.0);".into(),
            attributes: vec![("vaPosition".into(), "hz_Vertex.xyz".into())],
            ..Default::default()
        };
        if shadow {
            translate_shadow(&vertex, &fragment, &inputs, InterfaceLimits::WGPU_DEFAULT)
        } else {
            translate_gbuffers(
                &vertex,
                &fragment,
                Target::Buffers,
                &inputs,
                InterfaceLimits::WGPU_DEFAULT,
            )
        }
    }

    #[test]
    fn compute_dispatch_does_not_guess_unsupported_scalar_expressions() {
        for declaration in [
            "const ivec3 workGroups = ivec3(-1);",
            "const vec2 workGroupsRender = vec2(-0.5);",
            "const ivec3 workGroups = ivec3(int(1.0));",
        ] {
            let source = format!(
                "#version 430\nlayout(local_size_x=1) in;\n{declaration}\nvoid main(){{}}\n"
            );
            let pack =
                Pack::from_zip_bytes("dispatch.zip", zip(&[("shaders/composite.csh", &source)]))
                    .unwrap();
            assert!(
                translate_compute(&preprocess(&pack, "composite.csh", &Macros::standard()))
                    .is_err(),
                "{declaration}"
            );
        }
    }
    use crate::pack::tests::zip;
    use crate::{Macros, Pack, preprocess};

    pub(super) fn program(files: &[(&str, &str)], target: Target) -> Result<Program, Vec<Error>> {
        let files: Vec<(String, &str)> = files
            .iter()
            .map(|(p, t)| (format!("shaders/{p}"), *t))
            .collect();
        let files: Vec<(&str, &str)> = files.iter().map(|(p, t)| (p.as_str(), *t)).collect();
        let pack = Pack::from_zip_bytes("P.zip", zip(&files)).unwrap();
        let m = Macros::standard();
        translate_composite(
            &preprocess(&pack, "composite.vsh", &m),
            &preprocess(&pack, "composite.fsh", &m),
            target,
            InterfaceLimits::WGPU_DEFAULT,
        )
    }

    const VSH_120: &str = "#version 120\nvarying vec2 texcoord;\nvoid main() {\n    gl_Position = ftransform();\n    \
                           texcoord = (gl_TextureMatrix[0] * gl_MultiTexCoord0).xy;\n}\n";

    /// How many `pow` calls the fragment stage of `p` makes.
    fn pows(p: &Program) -> usize {
        let m = &p.fragment;
        m.functions
            .iter()
            .map(|(_, f)| f)
            .chain(m.entry_points.iter().map(|e| &e.function))
            .flat_map(|f| f.expressions.iter())
            .filter(|(_, e)| {
                matches!(
                    e,
                    naga::Expression::Math {
                        fun: naga::MathFunction::Pow,
                        ..
                    }
                )
            })
            .count()
    }

    /// A served `final` (`Target::LinearWindow`) encodes output 0 whatever form the pack writes
    /// it in: one `pow` more than the same program for the window, none for an integer output,
    /// whose values aren't light.
    #[test]
    fn a_linear_final_encodes_output_zero_in_every_form() {
        for (form, fsh, encoded) in [
            (
                "gl_FragColor",
                "#version 120\nvoid main() { gl_FragColor = vec4(3.0); }\n",
                true,
            ),
            (
                "gl_FragData",
                "#version 120\nvoid main() { gl_FragData[0] = vec4(3.0); gl_FragData[1] = vec4(1.0); }\n",
                true,
            ),
            (
                "out",
                "#version 330\nout vec4 c;\nvoid main() { c = vec4(3.0); }\n",
                true,
            ),
            (
                "location",
                "#version 330\nlayout(location = 1) out vec4 d;\nlayout(location = 0) out vec4 c;\nvoid main() { c = vec4(3.0); d = c; }\n",
                true,
            ),
            (
                "array",
                "#version 330\nout vec4 c[2];\nvoid main() { c[0] = vec4(3.0); c[1] = vec4(1.0); }\n",
                true,
            ),
            (
                "narrow",
                "#version 330\nlayout(location = 0) out vec3 c;\nvoid main() { c = vec3(3.0); }\n",
                true,
            ),
            (
                "components",
                "#version 440\nlayout(location = 0, component = 0) out vec2 a;\nlayout(location = 0, component = 2) out vec2 b;\nvoid main() { a = vec2(3.0); b = vec2(1.0); }\n",
                true,
            ),
            (
                "integer",
                "#version 330\nout ivec4 c;\nvoid main() { c = ivec4(3); }\n",
                false,
            ),
            (
                "only output 1",
                "#version 330\nlayout(location = 1) out vec4 c;\nvoid main() { c = vec4(3.0); }\n",
                false,
            ),
        ] {
            let files = [("composite.vsh", VSH_120), ("composite.fsh", fsh)];
            let window = program(&files, Target::Window).unwrap();
            let linear = program(&files, Target::LinearWindow).unwrap();
            assert_eq!(pows(&window), 0, "{form}");
            assert_eq!(pows(&linear), usize::from(encoded), "{form}");
        }
    }

    #[test]
    fn mixed_type_array_constructor_arguments_validate() {
        // Drivers take these; naga composed them unconverted ("Composing 0's component type").
        for body in [
            "int k[2] = int[2](1u, 2); return float(k[1]);",
            "float k[] = float[](1u, 2); return k[1];",
            "uint k[2] = uint[2](1.0, 2); return float(k[1]);",
            "vec2 k[2] = vec2[](ivec2(1), texcoord); return k[1].x;",
        ] {
            let fsh = format!(
                "#version 120\nvarying vec2 texcoord;\nfloat n2d() {{ {body} }}\nvoid main() {{ gl_FragColor = vec4(n2d()); }}\n"
            );
            let p = program(
                &[("composite.vsh", VSH_120), ("composite.fsh", &fsh)],
                Target::Window,
            );
            assert!(p.is_ok(), "{body}: {:?}", p.err());
        }
    }

    #[test]
    fn mixed_type_constructor_arguments_validate() {
        // Each kind of constructor and call, with arguments drivers convert (spec 5.4).
        let cases = [
            ("", "vec3 k = vec3(1u, 2, texcoord.x); return k.x;"),
            ("", "ivec2 k = ivec2(1u, 2.0); return float(k.x);"),
            ("", "mat2 m = mat2(1u, 2, texcoord.x, 4.0); return m[0].x;"),
            (
                "struct S { int a; float b; vec2 c; };\n",
                "S s = S(1u, 2, ivec2(3)); return s.b;",
            ),
            (
                "struct S { uint a; float b; };\n",
                "S s = S(1.0, 2); return s.b;",
            ),
            (
                "float h(float x, int y) { return x + float(y); }\n",
                "return h(1, 2);",
            ),
        ];
        let mut bad = Vec::new();
        for (decl, body) in cases {
            let fsh = format!(
                "#version 120\nvarying vec2 texcoord;\n{decl}float n2d() {{ {body} }}\nvoid main() {{ gl_FragColor = vec4(n2d()); }}\n"
            );
            let p = program(
                &[("composite.vsh", VSH_120), ("composite.fsh", &fsh)],
                Target::Window,
            );
            if let Err(e) = p {
                bad.push(format!("{body}: {:?}", e.first().map(|e| &e.message)));
            }
        }
        assert!(bad.is_empty(), "{}", bad.join("\n"));
    }

    #[test]
    fn compatibility_programs_translate() {
        let fsh = "#version 120\nuniform sampler2D colortex0;\nuniform sampler2D depthtex0;\nuniform float viewWidth;\n\
                   uniform bool hideGUI;\nuniform int frameCounter;\nvarying vec2 texcoord;\n\
                   vec3 tint(sampler2D s, vec2 c) { return texture2D(s, c).rgb; }\nvoid main() {\n    \
                   vec3 c = tint(colortex0, texcoord) * texture2D(depthtex0, texcoord).r;\n    if (hideGUI) c *= 0.5;\n    \
                   /* DRAWBUFFERS:04 */\n    gl_FragData[0] = vec4(c, 1.0);\n    gl_FragData[1] = vec4(frameCounter / viewWidth);\n}\n";
        let p = program(
            &[("composite.vsh", VSH_120), ("composite.fsh", fsh)],
            Target::Buffers,
        )
        .unwrap();
        let i = &p.interface;
        let samplers: Vec<(&str, u32)> = i
            .samplers
            .iter()
            .map(|s| (s.name.as_str(), s.binding))
            .collect();
        assert_eq!(samplers, [("colortex0", 1), ("depthtex0", 3)]);
        let uniforms: Vec<(&str, &str)> = i
            .uniforms
            .iter()
            .map(|u| (u.name.as_str(), u.ty.as_str()))
            .collect();
        assert_eq!(
            uniforms,
            [
                ("hz_target", "vec4"),
                ("hz_fog_color", "vec4"),
                ("hz_fog", "vec4"),
                ("hz_depth_linear", "vec4"),
                ("frameCounter", "int"),
                ("hideGUI", "bool"),
                ("viewWidth", "float")
            ]
        );
        assert_eq!(i.uniforms[0].offset, 0);
        assert!(i.uniform_size >= 28);
        assert_eq!(i.outputs, [0, 1]);
    }

    /// naga drops non-constant global initializers: they run in our `main`, one per declarator,
    /// converting as GLSL's initialization does.
    #[test]
    fn global_initializers_read_uniforms() {
        let fsh = "#version 120\nuniform float rainStrength;\nuniform ivec2 atlasSize;\n\
                   vec2 size = atlasSize;\nvec3 a = vec3(rainStrength), b = a * 2.0, c;\n\
                   const float k = rainStrength > 0.5 ? 1.0 : 0.0;\nfloat w[] = float[](rainStrength, 1.0);\n\
                   void main() { c = b; gl_FragColor = vec4(a + c, size.x * k + w[0]); }\n";
        let p = program(
            &[("composite.vsh", VSH_120), ("composite.fsh", fsh)],
            Target::Window,
        );
        assert!(p.is_ok(), "{:?}", p.err());
    }

    /// `sqrt` of a negative is undefined in GLSL: in functions it reads zero, as packs written
    /// against GL drivers expect at `sqrt(1.0 - y * y)` with y rounding just above 1. A global
    /// constant keeps the built-in, so it stays a constant (an array's size here).
    #[test]
    fn sqrt_in_functions_never_takes_a_negative() {
        let fsh = "#version 120\nconst int n = int(sqrt(16.0));\nfloat w[n];\n\
                   vec2 f(vec2 v) { float y = v.x; return vec2(sqrt(1.0 - y * y), sqrt(v).y); }\n\
                   void main() { w[3] = 1.0; gl_FragColor = vec4(f(vec2(1.0)), w[3], 1.0); }\n";
        let p = program(
            &[("composite.vsh", VSH_120), ("composite.fsh", fsh)],
            Target::Window,
        )
        .unwrap();
        let clamped = p.fragment.functions.iter().any(|(_, f)| {
            f.expressions.iter().any(|(_, e)| {
                matches!(e, naga::Expression::Math { fun: naga::MathFunction::Sqrt, arg, .. }
                    if matches!(f.expressions[*arg], naga::Expression::Math { fun: naga::MathFunction::Max, .. }))
            })
        });
        assert!(clamped, "sqrt's argument is clamped at zero");
    }

    /// #8175: a `bool` member of a `layout(std430)` buffer (GLSL: size and alignment 4) is
    /// "not host-shareable" to naga. The shapes packs write: read in a condition, in an
    /// expression, written from a comparison, an array of them, beside other members.
    #[test]
    fn bool_members_of_std430_buffers_translate() {
        let mut failures = Vec::new();
        for (block, body) in [
            (
                "layout(std430, binding = 4) buffer State { mat4 matrix; bool flag; };",
                "if (flag) { gl_FragColor = vec4(1.0); } else { gl_FragColor = vec4(0.0); }",
            ),
            (
                "layout(std430, binding = 4) buffer State { bool flag; };",
                "gl_FragColor = vec4(float(flag), 0.0, 0.0, 1.0);",
            ),
            (
                "layout(std430, binding = 4) buffer State { int count; bool flag; } state;",
                "gl_FragColor = vec4(state.flag ? 1.0 : 0.0, float(state.count), 0.0, 1.0);",
            ),
            (
                "layout(std430, binding = 4) buffer State { bool flags[4]; };",
                "gl_FragColor = vec4(flags[2] && !flags[1] ? 1.0 : 0.0, 0.0, 0.0, 1.0);",
            ),
            (
                "layout(std430, binding = 4) buffer State { vec2 size; bool flag; };",
                "flag = size.x > 1.0;
    gl_FragColor = vec4(size, flag ? 1.0 : 0.0, 1.0);",
            ),
        ] {
            let fsh = format!(
                "#version 430 compatibility
{block}
void main() {{
    {body}
}}
"
            );
            if let Err(e) = program(
                &[("composite.vsh", VSH_120), ("composite.fsh", &fsh)],
                Target::Buffers,
            ) {
                failures.push(format!("`{block}` / `{body}`: {e:?}"));
            }
        }
        assert!(
            failures.is_empty(),
            "{}",
            failures.join(
                "
"
            )
        );
    }

    /// #8175: what the rewrite cannot make sure of is refused with the member's name and its
    /// line, not left to naga's "Global variable [6] '' is invalid".
    #[test]
    fn bool_buffer_members_that_cannot_be_rewritten_are_named() {
        for (block, body, wanted) in [
            (
                "layout(std430, binding = 4) buffer State { bool flag; };",
                "flag |= true;",
                "`flag`: `|=`",
            ),
            (
                "layout(std430, binding = 4) buffer State { bool flag; };",
                "bool other = (flag = true);",
                "`flag` is assigned inside an expression",
            ),
            (
                "layout(std430, binding = 4) buffer State { bool flag; };",
                "bool flag = false;",
                "`flag` is also declared as a local or parameter",
            ),
            (
                "layout(std430, binding = 4) buffer State { bvec2 pair; };",
                "",
                "`pair`: a `bvec2` is not supported",
            ),
            (
                "layout(std430, binding = 4) buffer State { bool flag; } states[2];",
                "",
                "an instance array",
            ),
        ] {
            let fsh = format!(
                "#version 430 compatibility
{block}
void main() {{
    {body}
    gl_FragColor = vec4(1.0);
}}
"
            );
            let errors = program(
                &[("composite.vsh", VSH_120), ("composite.fsh", &fsh)],
                Target::Buffers,
            )
            .err()
            .unwrap_or_else(|| panic!("`{body}` translated"));
            let error = errors
                .iter()
                .find(|e| e.message.contains(wanted))
                .unwrap_or_else(|| panic!("`{wanted}` in {errors:?}"));
            assert_eq!(error.file, "composite.fsh");
            assert!(error.line >= 2, "{error:?}");
            assert!(!error.message.contains("host-shareable"), "{error:?}");
        }
    }

    /// #8175: a compute program reads and writes a `bool` of its buffer too.
    #[test]
    fn bool_members_of_std430_buffers_translate_in_compute_programs() {
        let source = "#version 430
layout(local_size_x = 1) in;
                      layout(std430, binding = 3) buffer State { int count; bool flag; };
                      void main() {
    flag = count > 2;
    if (flag) { count = 0; }
}
";
        let pack = Pack::from_zip_bytes("P.zip", zip(&[("shaders/setup.csh", source)])).unwrap();
        let stage = crate::preprocess(&pack, "setup.csh", &crate::Macros::standard());
        let result = crate::translate_compute(&stage);
        assert!(result.is_ok(), "{:?}", result.err());
    }

    #[test]
    fn core_programs_translate() {
        let vsh = "#version 330 core\nin vec3 vaPosition;\nin vec2 vaUV0;\nuniform mat4 modelViewMatrix, projectionMatrix;\n\
                   out vec2 uv;\nflat out int flatId;\nvoid main() {\n    \
                   gl_Position = projectionMatrix * modelViewMatrix * vec4(vaPosition, 1.0);\n    uv = vaUV0;\n    flatId = 1;\n}\n";
        let fsh = "#version 330 core\nin vec2 uv;\nuniform sampler2D colortex0;\nuniform usampler2D colortex5;\n\
                   layout(location = 2) out vec4 color;\nvoid main() {\n    \
                   if (texture(colortex0, uv).a < 0.1) discard;\n    color = texture(colortex0, uv) + float(texelFetch(colortex5, ivec2(gl_FragCoord.xy), 0).r);\n}\n";
        let p = program(
            &[("composite.vsh", vsh), ("composite.fsh", fsh)],
            Target::Window,
        )
        .unwrap();
        assert_eq!(p.interface.outputs, [2]);
        assert!(
            !p.interface
                .uniforms
                .iter()
                .any(|u| u.name == "projectionMatrix" || u.name == "modelViewMatrix")
        );
    }

    /// The core profile's matrices in the programs that draw the world (Pixel Perfect, Round
    /// World): zero, they would put every vertex in one point and the world would not draw. A
    /// parameter or a member of the same name stays what it is.
    #[test]
    fn core_matrices_read_the_programs_own() {
        let vsh = "#version 330 core\nin vec3 vaPosition;\nin vec3 vaNormal;\nin ivec2 vaUV2;\n\
                   uniform mat4 modelViewMatrix, projectionMatrix;\nuniform mat3 normalMatrix;\n\
                   uniform mat4 modelViewMatrixInverse;\nuniform vec3 chunkOffset;\n\
                   struct S { mat4 projectionMatrix; };\nout vec3 n;\n\
                   vec4 place(mat4 projectionMatrix, vec3 p) { return projectionMatrix * vec4(p, 1.0); }\n\
                   void main() {\n    S s;\n    s.projectionMatrix = projectionMatrix;\n    \
                   n = normalMatrix * vaNormal + (modelViewMatrixInverse * vec4(0.0)).xyz + vec3(vaUV2, 0.0);\n    \
                   gl_Position = place(s.projectionMatrix * modelViewMatrix, vaPosition + chunkOffset);\n}\n";
        let fsh = "#version 330 core\nuniform mat4 projectionMatrixInverse;\nin vec3 n;\n\
                   /* DRAWBUFFERS:0 */\nlayout(location = 0) out vec4 color;\n\
                   void main() {\n    color = projectionMatrixInverse * vec4(n, 1.0);\n}\n";
        let files = [
            ("shaders/gbuffers_terrain.vsh", vsh),
            ("shaders/gbuffers_terrain.fsh", fsh),
        ];
        let pack = Pack::from_zip_bytes("P.zip", zip(&files)).unwrap();
        let m = Macros::standard();
        let inputs = GbuffersInputs {
            body: "    hz_Vertex = vec4(0.0, 0.0, 0.0, 1.0);\n".into(),
            attributes: [
                ("vaPosition", "hz_Vertex.xyz"),
                ("vaNormal", "vec3(0.0, 1.0, 0.0)"),
                ("vaUV2", "vec2(0.0)"),
            ]
            .iter()
            .map(|&(n, v)| (n.to_owned(), v.to_owned()))
            .collect(),
            ..Default::default()
        };
        let vertex = preprocess(&pack, "gbuffers_terrain.vsh", &m);
        let fragment = preprocess(&pack, "gbuffers_terrain.fsh", &m);
        let drawn = translate_gbuffers(
            &vertex,
            &fragment,
            Target::Buffers,
            &inputs,
            InterfaceLimits::WGPU_DEFAULT,
        )
        .unwrap_or_else(|e| panic!("{e:?}"));
        let shadow = translate_shadow(&vertex, &fragment, &inputs, InterfaceLimits::WGPU_DEFAULT)
            .unwrap_or_else(|e| panic!("{e:?}"));
        for p in [&drawn, &shadow] {
            let names: Vec<&str> = p
                .interface
                .uniforms
                .iter()
                .map(|u| u.name.as_str())
                .collect();
            for (matrix, ..) in scan::CORE_MATRICES {
                assert!(!names.contains(&matrix), "{matrix} in {names:?}");
            }
            assert!(names.contains(&"gbufferModelView"));
            assert!(names.contains(&"chunkOffset"));
        }
        let names = |p: &Program| {
            p.interface
                .uniforms
                .iter()
                .any(|u| u.name == "shadowModelView")
        };
        assert!(names(&shadow));
        assert!(!names(&drawn));
    }

    /// `gl_FogFragCoord` travels from the vertex stage to the fragment stage as a float (MakeUp,
    /// E-LITE, VanillAA).
    #[test]
    fn fog_frag_coord_is_a_varying() {
        let vsh = "#version 120\nvarying vec2 texcoord;\nvoid main() {\n    gl_Position = ftransform();\n    \
                   texcoord = gl_MultiTexCoord0.xy;\n    gl_FogFragCoord = length((gl_ModelViewMatrix * gl_Vertex).xyz);\n}\n";
        let fsh = "#version 120\nvarying vec2 texcoord;\n\
                   void main() { gl_FragColor = vec4(vec3(texcoord, gl_FogFragCoord * 0.01), 1.0); }\n";
        let p = program(
            &[("composite.vsh", vsh), ("composite.fsh", fsh)],
            Target::Buffers,
        );
        assert!(p.is_ok(), "{:?}", p.err());
        // Read by the fragment stage without the vertex stage writing it: still declared.
        let p = program(
            &[("composite.vsh", VSH_120), ("composite.fsh", fsh)],
            Target::Buffers,
        );
        assert!(p.is_ok(), "{:?}", p.err());
    }

    /// #8174: the interpolation qualifiers on a varying, in the order and the profile packs write
    /// them. The reporter's own two-line pair first; each variant alone, so one failing shows.
    #[test]
    fn interpolation_qualifiers_translate_on_varyings() {
        let vsh = |version: &str, decl: &str| {
            format!(
                "#version {version}
{decl}
void main() {{
    texcoord = gl_MultiTexCoord0.xy;
                     gl_Position = gl_ModelViewProjectionMatrix * gl_Vertex;
}}
"
            )
        };
        let fsh = |version: &str, decl: &str| {
            format!(
                "#version {version}
{decl}
void main() {{ gl_FragColor = vec4(texcoord, 0.0, 1.0); }}
"
            )
        };
        let mut failures = Vec::new();
        for version in ["430 compatibility", "330 compatibility", "430"] {
            for qualifier in [
                "flat",
                "smooth",
                "centroid",
                "noperspective",
                "centroid smooth",
                "flat centroid",
                "centroid flat",
            ] {
                for order in [0, 1] {
                    let (out, input) = if order == 0 {
                        (
                            format!("{qualifier} out vec2 texcoord;"),
                            format!("{qualifier} in vec2 texcoord;"),
                        )
                    } else {
                        (
                            format!("out {qualifier} vec2 texcoord;"),
                            format!("in {qualifier} vec2 texcoord;"),
                        )
                    };
                    let p = program(
                        &[
                            ("composite.vsh", &vsh(version, &out)),
                            ("composite.fsh", &fsh(version, &input)),
                        ],
                        Target::Buffers,
                    );
                    if let Err(e) = p {
                        failures.push(format!("{version}: `{out}` / `{input}`: {e:?}"));
                    }
                }
            }
        }
        assert!(
            failures.is_empty(),
            "{}",
            failures.join(
                "
"
            )
        );
    }

    /// #8174: the same qualifiers on the members of an interface block, which is how packs with
    /// a `dimensions/` folder pass their varyings. Before #6875 the members' `flat` reached naga
    /// as "Expected Void, Struct or a type, found Interpolation(Flat)".
    #[test]
    fn interpolation_qualifiers_translate_on_interface_block_members() {
        let mut failures = Vec::new();
        for member in [
            "flat vec2 texcoord;",
            "flat int id; vec2 texcoord;",
            "smooth vec2 texcoord;",
            "centroid vec2 texcoord;",
            "noperspective vec2 texcoord;",
            "flat centroid vec2 texcoord;",
            "centroid flat vec2 texcoord;",
            "flat sample vec2 texcoord;",
            "sample flat vec2 texcoord;",
            "layout(location = 1) flat vec2 texcoord;",
        ] {
            let id_out = if member.contains("int id") {
                "    vOut.id = 1;
"
            } else {
                ""
            };
            let vsh = format!(
                "#version 430 compatibility
out VertexData {{ {member} }} vOut;
void main() {{
{id_out}                     vOut.texcoord = gl_MultiTexCoord0.xy;
    gl_Position = gl_ModelViewProjectionMatrix * gl_Vertex;
}}
"
            );
            let fsh = format!(
                "#version 430 compatibility
in VertexData {{ {member} }} vIn;
                 void main() {{ gl_FragColor = vec4(vIn.texcoord, 0.0, 1.0); }}
"
            );
            if let Err(e) = program(
                &[("composite.vsh", &vsh), ("composite.fsh", &fsh)],
                Target::Buffers,
            ) {
                failures.push(format!("`{member}`: {e:?}"));
            }
        }
        assert!(
            failures.is_empty(),
            "{}",
            failures.join(
                "
"
            )
        );
    }

    #[test]
    fn frag_coord_is_set_for_every_target() {
        let fsh = "#version 120\nvoid main() { gl_FragColor = vec4(gl_FragCoord.x); }\n";
        for target in [Target::Buffers, Target::Window] {
            let p = program(
                &[("composite.vsh", VSH_120), ("composite.fsh", fsh)],
                target,
            )
            .unwrap();
            let m = &p.fragment;
            let (handle, _) = m
                .global_variables
                .iter()
                .find(|(_, g)| g.name.as_deref() == Some("hz_FragCoord"))
                .unwrap();
            // naga calls our `main` from its entry point: look in every function.
            let functions = m.functions.iter().map(|(_, f)| f);
            let stores = functions.chain([&m.entry_points[0].function]).any(|f| {
                f.body.iter().any(|s| match s {
                    naga::Statement::Store { pointer, .. } => {
                        matches!(f.expressions[*pointer], naga::Expression::GlobalVariable(h) if h == handle)
                    }
                    _ => false,
                })
            });
            assert!(stores, "{target:?}: main does not set hz_FragCoord");
        }
    }

    /// Every float output, gl_FragData's and the pack's own, goes through `hz_finite` after the
    /// pack's main; an integer output does not.
    #[test]
    fn float_outputs_are_kept_finite() {
        let fsh = "#version 330\nlayout(location = 1) out vec4 color;\nlayout(location = 2) out vec2 normal;\nlayout(location = 3) out ivec4 id;\nvoid main() { color = vec4(1.0); normal = vec2(1.0); id = ivec4(1); }\n";
        let p = program(
            &[("composite.vsh", VSH_120), ("composite.fsh", fsh)],
            Target::Buffers,
        )
        .unwrap();
        let m = &p.fragment;
        let functions: Vec<_> = m.functions.iter().map(|(_, f)| f).collect();
        let calls = |f: &naga::Function| {
            f.body
                .iter()
                .filter(|s| {
                    matches!(s, naga::Statement::Call { function, .. }
                        if m.functions[*function].name.as_deref() == Some("hz_finite"))
                })
                .count()
        };
        // Our `main` (the vector `hz_finite` calls the scalar one too).
        let main = functions
            .iter()
            .filter(|f| f.name.as_deref() == Some("main"))
            .chain([&&m.entry_points[0].function])
            .map(|f| calls(f))
            .max();
        assert_eq!(main, Some(2));
        assert_eq!(
            float_output("layout(location = 0) out vec3 albedo;"),
            Some("albedo".into())
        );
        assert_eq!(float_output("layout(location = 0) out vec4 data[2];"), None);
        assert_eq!(float_output("layout(location = 0) out uvec2 mask;"), None);
    }

    /// Code after an unconditional `discard` (BSL's `gbuffers_clouds` with its own clouds on)
    /// or `return;` still makes a valid module.
    #[test]
    fn code_after_discard_or_return_translates() {
        let vsh = "#version 120\nvoid main() { gl_Position = ftransform(); }\n";
        for fsh in [
            "#version 120\nuniform sampler2D texture;\nvoid main() {\n    discard;\n    vec4 c = texture2D(texture, vec2(0.5));\n    gl_FragData[0] = c;\n}\n",
            "#version 120\nvoid main() {\n    gl_FragData[0] = vec4(1.0);\n    return;\n    gl_FragData[0] = vec4(0.5);\n}\n",
        ] {
            let files = [
                ("shaders/gbuffers_clouds.vsh", vsh),
                ("shaders/gbuffers_clouds.fsh", fsh),
            ];
            let pack = Pack::from_zip_bytes("P.zip", zip(&files)).unwrap();
            let m = Macros::standard();
            let inputs = GbuffersInputs {
                body: "    hz_Vertex = vec4(0.0, 0.0, 0.0, 1.0);\n".into(),
                ..Default::default()
            };
            translate_gbuffers(
                &preprocess(&pack, "gbuffers_clouds.vsh", &m),
                &preprocess(&pack, "gbuffers_clouds.fsh", &m),
                Target::Buffers,
                &inputs,
                InterfaceLimits::WGPU_DEFAULT,
            )
            .unwrap_or_else(|e| panic!("{fsh}: {e:?}"));
        }
    }

    #[test]
    fn the_cut_of_a_cutout_texture_is_read_from_its_discard() {
        let cut = |code: &str| scan::alpha_cut(&crate::macros::lex(code));
        assert_eq!(cut("if (color.a <= 0.5) discard;"), Some(0.5));
        assert_eq!(
            cut("if (c.a < 0.1) { discard; } if (texture2D(t, uv).a < 0.3f) discard;"),
            Some(0.3)
        );
        assert_eq!(
            cut("if (fog < dither) discard; if (c.a < cut) discard;"),
            None
        );
    }

    #[test]
    fn paged_maps_read_through_their_page_table() {
        let vsh = "#version 120\nvarying vec2 uv;\nvoid main() { gl_Position = ftransform(); uv = gl_MultiTexCoord0.st; }\n";
        // A read with a bias, at a level, with gradients; a local named like a map is not one.
        let fsh = "#version 120\nuniform sampler2D normals;\nuniform sampler2D specular;\nvarying vec2 uv;\n\
                   float f() { float normals = 0.5; return normals; }\n\
                   void main() { gl_FragData[0] = texture2D(normals, uv, -1.0) + texture2DLod(specular, uv, 0.0)\n\
                   + textureGrad(normals, uv, dFdx(uv), dFdy(uv)) + vec4(f()); }\n";
        let files = [
            ("shaders/gbuffers_entities.vsh", vsh),
            ("shaders/gbuffers_entities.fsh", fsh),
        ];
        let pack = Pack::from_zip_bytes("P.zip", zip(&files)).unwrap();
        let m = Macros::standard();
        for paged_maps in [false, true] {
            let inputs = GbuffersInputs {
                body: "    hz_Vertex = vec4(0.0, 0.0, 0.0, 1.0);\n".into(),
                paged_maps,
                ..Default::default()
            };
            let p = translate_gbuffers(
                &preprocess(&pack, "gbuffers_entities.vsh", &m),
                &preprocess(&pack, "gbuffers_entities.fsh", &m),
                Target::Buffers,
                &inputs,
                InterfaceLimits::WGPU_DEFAULT,
            )
            .unwrap_or_else(|e| panic!("{e:?}"));
            // Calls of the functions named `name`, in every function's body.
            let calls = |name: &str| {
                let bodies: Vec<String> = (p.fragment.functions.iter().map(|(_, f)| &f.body))
                    .chain([&p.fragment.entry_points[0].function.body])
                    .map(|body| format!("{body:?}"))
                    .collect();
                (p.fragment.functions.iter())
                    .filter(|(_, f)| f.name.as_deref() == Some(name))
                    .map(|(h, _)| {
                        let call = format!("function: {h:?}");
                        bodies
                            .iter()
                            .map(|b| b.matches(&call).count())
                            .sum::<usize>()
                    })
                    .sum::<usize>()
            };
            // The three reads of the maps, and each of the three overloads reading.
            let n = if paged_maps { 3 } else { 0 };
            assert_eq!((calls("hz_pagedTexture"), calls("hz_pagedRead")), (n, n));
        }
    }

    #[test]
    fn shadow_water_inside_a_boats_patch_is_discarded() {
        let vsh = "#version 120\nvoid main() { gl_Position = ftransform(); }\n";
        let fsh = "#version 120\nvoid main() { gl_FragData[0] = vec4(0.2, 0.4, 0.8, 0.5); }\n";
        let files = [("shaders/shadow.vsh", vsh), ("shaders/shadow.fsh", fsh)];
        let pack = Pack::from_zip_bytes("P.zip", zip(&files)).unwrap();
        let m = Macros::standard();
        for water_patches in [false, true] {
            let inputs = GbuffersInputs {
                body: "    hz_Vertex = vec4(0.0, 0.0, 0.0, 1.0);\n".into(),
                water_patches,
                ..Default::default()
            };
            let p = translate_shadow(
                &preprocess(&pack, "shadow.vsh", &m),
                &preprocess(&pack, "shadow.fsh", &m),
                &inputs,
                InterfaceLimits::WGPU_DEFAULT,
            )
            .unwrap_or_else(|e| panic!("{e:?}"));
            let boxes = (p.interface.uniforms.iter())
                .filter(|u| u.name.starts_with("sunriseWaterPatch"))
                .count();
            let kills = (p.fragment.functions.iter().map(|(_, f)| f))
                .chain([&p.fragment.entry_points[0].function])
                .any(|f| format!("{:?}", f.body).contains("Kill"));
            let expected = if water_patches {
                2 * WATER_PATCHES + 1
            } else {
                0
            };
            assert_eq!((boxes, kills), (expected, water_patches));
        }
    }

    #[test]
    fn water_behind_a_boats_patch_is_discarded() {
        let vsh = "#version 120\nvoid main() { gl_Position = ftransform(); }\n";
        let fsh = "#version 120\n#extension GL_ARB_shader_texture_lod : enable\n\
                   void main() { gl_FragData[0] = vec4(0.2, 0.4, 0.8, 0.5); }\n";
        let files = [
            ("shaders/gbuffers_water.vsh", vsh),
            ("shaders/gbuffers_water.fsh", fsh),
        ];
        let pack = Pack::from_zip_bytes("P.zip", zip(&files)).unwrap();
        let m = Macros::standard();
        for water_mask in [false, true] {
            let inputs = GbuffersInputs {
                body: "    hz_Vertex = vec4(0.0, 0.0, 0.0, 1.0);\n".into(),
                water_mask,
                ..Default::default()
            };
            let p = translate_gbuffers(
                &preprocess(&pack, "gbuffers_water.vsh", &m),
                &preprocess(&pack, "gbuffers_water.fsh", &m),
                Target::Buffers,
                &inputs,
                InterfaceLimits::WGPU_DEFAULT,
            )
            .unwrap_or_else(|e| panic!("{e:?}"));
            let sampler = (p.interface.samplers.iter()).any(|s| s.name == WATER_MASK);
            let kills = (p.fragment.functions.iter().map(|(_, f)| f))
                .chain([&p.fragment.entry_points[0].function])
                .any(|f| format!("{:?}", f.body).contains("Kill"));
            // The pack's own program discards nothing: only our check does.
            assert_eq!((sampler, kills), (water_mask, water_mask));
        }
    }

    #[test]
    fn the_alpha_test_discards_below_its_reference() {
        assert_eq!(
            AlphaTest::parse("GREATER 0.1"),
            Some(Some(AlphaTest {
                op: ">",
                reference: 0.1
            }))
        );
        assert_eq!(AlphaTest::parse("off"), Some(None));
        assert_eq!(AlphaTest::parse("GL_ALWAYS 0"), Some(None));
        assert_eq!(AlphaTest::parse("SOMETIMES 0.5"), None);
        let vsh = "#version 120\nvoid main() { gl_Position = ftransform(); }\n";
        let legacy = "#version 120\nvoid main() { gl_FragData[0] = vec4(0.5); }\n";
        let outs =
            "#version 330\nlayout(location = 0) out vec4 c;\nvoid main() { c = vec4(0.5); }\n";
        for (fsh, kills) in [(legacy, true), (outs, false)] {
            let files = [
                ("shaders/gbuffers_entities.vsh", vsh),
                ("shaders/gbuffers_entities.fsh", fsh),
            ];
            let pack = Pack::from_zip_bytes("P.zip", zip(&files)).unwrap();
            let m = Macros::standard();
            let inputs = GbuffersInputs {
                body: "    hz_Vertex = vec4(0.0, 0.0, 0.0, 1.0);\n".into(),
                alpha_test: AlphaTest::parse("GREATER 0.1").unwrap(),
                ..Default::default()
            };
            let p = translate_gbuffers(
                &preprocess(&pack, "gbuffers_entities.vsh", &m),
                &preprocess(&pack, "gbuffers_entities.fsh", &m),
                Target::Buffers,
                &inputs,
                InterfaceLimits::WGPU_DEFAULT,
            )
            .unwrap_or_else(|e| panic!("{e:?}"));
            let functions = p.fragment.functions.iter().map(|(_, f)| f);
            let kill = functions
                .chain([&p.fragment.entry_points[0].function])
                .any(|f| format!("{:?}", f.body).contains("Kill"));
            // With `out` variables the pack tests alpha itself.
            assert_eq!(kill, kills, "{fsh}");
        }
    }

    /// `at_velocity`, given by the game from the previous frame's view, brings
    /// `gbufferPreviousModelView` into the block when the pack declares the attribute, and only
    /// then.
    #[test]
    fn a_game_attribute_brings_the_previous_view_it_reads() {
        let translate = |declares: bool| {
            let attribute = if declares {
                "attribute vec3 at_velocity;\n"
            } else {
                ""
            };
            let read = if declares { "at_velocity" } else { "vec3(0.0)" };
            let vsh = format!(
                "#version 120\n{attribute}varying vec3 v;\nvoid main() {{\n    gl_Position = ftransform();\n    v = {read};\n}}\n"
            );
            let fsh = "#version 120\nvarying vec3 v;\nvoid main() {\n    gl_FragData[0] = vec4(v, 1.0);\n}\n";
            let files = [
                ("shaders/gbuffers_entities.vsh", vsh.as_str()),
                ("shaders/gbuffers_entities.fsh", fsh),
            ];
            let pack = Pack::from_zip_bytes("P.zip", zip(&files)).unwrap();
            let m = Macros::standard();
            let game = GbuffersInputs {
                declarations: "layout(location = 0) in vec3 game_pos;\n\
                               vec3 game_velocity(mat4 now, mat4 then) { return (now * vec4(game_pos, 1.0) - then * vec4(game_pos, 1.0)).xyz; }\n"
                    .into(),
                body: "    hz_Vertex = vec4(game_pos, 1.0);\n    hz_Color = vec4(1.0);\n".into(),
                attributes: vec![(
                    "at_velocity".into(),
                    "game_velocity(gbufferModelView, gbufferPreviousModelView)".into(),
                )],
                ..Default::default()
            };
            let p = translate_gbuffers(
                &preprocess(&pack, "gbuffers_entities.vsh", &m),
                &preprocess(&pack, "gbuffers_entities.fsh", &m),
                Target::Buffers,
                &game,
                InterfaceLimits::WGPU_DEFAULT,
            )
            .unwrap_or_else(|e| panic!("{e:?}"));
            p.interface
                .uniforms
                .iter()
                .any(|u| u.name == "gbufferPreviousModelView")
        };
        assert!(
            translate(true),
            "declared at_velocity: the previous view is in the block"
        );
        assert!(!translate(false), "no at_velocity: no previous view");
    }

    #[test]
    fn gbuffers_programs_read_the_games_vertices() {
        let vsh = "#version 120\nattribute vec4 mc_Entity;\nattribute vec2 mc_midTexCoord;\nvarying vec2 uv;\nvarying vec2 light;\n\
                   varying vec4 color;\nvarying vec3 normal;\nvarying float id;\nvoid main() {\n    \
                   gl_Position = ftransform();\n    uv = (gl_TextureMatrix[0] * gl_MultiTexCoord0).xy;\n    \
                   light = (gl_TextureMatrix[1] * gl_MultiTexCoord1).xy;\n    color = gl_Color;\n    \
                   normal = normalize(gl_NormalMatrix * gl_Normal);\n    id = mc_Entity.x + mc_midTexCoord.x;\n}\n";
        let fsh = "#version 120\nuniform sampler2D texture;\nuniform sampler2D lightmap;\nuniform mat4 gbufferModelView;\n\
                   uniform int renderStage;\nvarying vec2 uv;\nvarying vec2 light;\nvarying vec4 color;\nvarying vec3 normal;\nvarying float id;\n\
                   void main() {\n    vec4 c = texture2D(texture, uv) * texture2D(lightmap, light) * color;\n    \
                   /* DRAWBUFFERS:02 */\n    gl_FragData[0] = c * gl_FragCoord.z * float(renderStage);\n    \
                   gl_FragData[1] = vec4(normal * 0.5 + 0.5, id);\n}\n";
        let files: Vec<(String, &str)> =
            [("gbuffers_terrain.vsh", vsh), ("gbuffers_terrain.fsh", fsh)]
                .iter()
                .map(|(p, t)| (format!("shaders/{p}"), *t))
                .collect();
        let files: Vec<(&str, &str)> = files.iter().map(|(p, t)| (p.as_str(), *t)).collect();
        let pack = Pack::from_zip_bytes("P.zip", zip(&files)).unwrap();
        let m = Macros::standard();
        let game = GbuffersInputs {
            declarations: "layout(location = 0) in vec3 game_pos;\nlayout(location = 1) in uvec2 game_uv;".into(),
            body: "    hz_Vertex = vec4(game_pos, 1.0);\n    hz_MultiTexCoord0 = vec4(vec2(game_uv) / 32768.0, 0.0, 1.0);\n    \
                   hz_MultiTexCoord1 = vec4(240.0, 240.0, 0.0, 1.0);\n    hz_Color = vec4(1.0);\n    hz_Normal = vec3(0.0, 1.0, 0.0);\n"
                .into(),
            attributes: vec![("mc_midTexCoord".into(), "vec2(game_uv) / 32768.0".into())],
            ..Default::default()
        };
        let p = translate_gbuffers(
            &preprocess(&pack, "gbuffers_terrain.vsh", &m),
            &preprocess(&pack, "gbuffers_terrain.fsh", &m),
            Target::Buffers,
            &game,
            InterfaceLimits::WGPU_DEFAULT,
        )
        .unwrap_or_else(|e| panic!("{e:?}"));
        let names: Vec<&str> = p
            .interface
            .uniforms
            .iter()
            .map(|u| u.name.as_str())
            .collect();
        for name in [
            "gbufferModelView",
            "gbufferProjection",
            "gbufferModelViewInverse",
        ] {
            assert!(names.contains(&name), "{name} missing from {names:?}");
        }
        assert_eq!(p.interface.outputs, vec![0, 1]);
        // renderStage is set per draw, in its own block.
        assert!(p.interface.draw && !names.contains(&"renderStage"));
        let per_draw = p.fragment.global_variables.iter().any(|(_, v)| {
            v.binding
                .as_ref()
                .is_some_and(|b| b.group == 2 && b.binding == 0)
        });
        assert!(per_draw);
        let inputs: Vec<&str> = p.vertex.entry_points[0]
            .function
            .arguments
            .iter()
            .filter_map(|a| a.name.as_deref())
            .collect();
        assert!(
            inputs.contains(&"game_pos") && inputs.contains(&"game_uv"),
            "{inputs:?}"
        );
        // From the light, the compatibility matrices are the shadow camera's.
        let shadow = translate_shadow(
            &preprocess(&pack, "gbuffers_terrain.vsh", &m),
            &preprocess(&pack, "gbuffers_terrain.fsh", &m),
            &game,
            InterfaceLimits::WGPU_DEFAULT,
        )
        .unwrap_or_else(|e| panic!("{e:?}"));
        let names: Vec<&str> = (shadow.interface.uniforms.iter())
            .map(|u| u.name.as_str())
            .collect();
        for name in ["shadowModelView", "shadowProjection", "gbufferModelView"] {
            assert!(names.contains(&name), "{name} missing from {names:?}");
        }
    }

    #[test]
    fn vertex_outputs_the_fragment_stage_never_reads_take_no_location() {
        // As GL's linker drops an inactive varying: only `seen` travels. The others stay
        // globals of the vertex stage, which still reads what it wrote into them.
        let vsh = "#version 120\nvarying vec4 seen;\nflat varying int count;\nvarying mat3 tbn;\n\
                   varying vec2 uvs[2];\nvoid main() {\n    gl_Position = ftransform();\n    \
                   count = 3;\n    tbn = mat3(2.0);\n    uvs[1] = vec2(4.0);\n    \
                   seen = vec4(float(count), tbn[0][0], uvs[1]);\n}\n";
        let fsh = "#version 120\nvarying vec4 seen;\nflat varying int count;\nvarying mat3 tbn;\n\
                   varying vec2 uvs[2];\nvoid main() { gl_FragColor = seen; }\n";
        let p = program(
            &[("composite.vsh", vsh), ("composite.fsh", fsh)],
            Target::Buffers,
        )
        .unwrap_or_else(|e| panic!("{e:?}"));
        let locations = |module: &naga::Module, output: bool| -> Vec<u32> {
            let f = &module.entry_points[0].function;
            let bindings: Vec<Option<naga::Binding>> = if output {
                let ty = f.result.as_ref().map(|r| r.ty);
                match ty.map(|t| &module.types[t].inner) {
                    Some(naga::TypeInner::Struct { members, .. }) => {
                        members.iter().map(|m| m.binding.clone()).collect()
                    }
                    _ => f.result.iter().map(|r| r.binding.clone()).collect(),
                }
            } else {
                f.arguments.iter().map(|a| a.binding.clone()).collect()
            };
            bindings
                .into_iter()
                .filter_map(|b| match b {
                    Some(naga::Binding::Location { location, .. }) => Some(location),
                    _ => None,
                })
                .collect()
        };
        assert_eq!(locations(&p.vertex, true), [0]);
        assert_eq!(locations(&p.fragment, false), [0]);
    }

    #[test]
    fn matrix_and_array_varyings_travel_in_parts() {
        let vsh = "#version 120\nvarying mat3 tbn;\nflat varying ivec2 ids[2];\nvarying mat2x3 m[2];\n\
                   void main() {\n    gl_Position = ftransform();\n    tbn = mat3(2.0);\n    \
                   ids[1] = ivec2(3);\n    m[1][0] = vec3(4.0);\n}\n";
        let fsh = "#version 120\nvarying mat3 tbn;\nflat varying ivec2 ids[2];\nvarying mat2x3 m[2];\n\
                   void main() { gl_FragColor = vec4(tbn[2] + m[1][0], float(ids[1].x)); }\n";
        let p = program(
            &[("composite.vsh", vsh), ("composite.fsh", fsh)],
            Target::Buffers,
        )
        .unwrap_or_else(|e| panic!("{e:?}"));
        let inputs = p.fragment.entry_points[0].function.arguments.len();
        // 3 columns + 2 elements + 2 x 2 columns, and the fragment position.
        assert!(inputs >= 9, "{inputs} inputs");
        assert_eq!(
            varying_parts("flat ivec2 @[2];", 31).unwrap().unwrap().1,
            [
                ("flat ivec2 @;".to_owned(), "[0]".to_owned()),
                ("flat ivec2 @;".to_owned(), "[1]".to_owned())
            ]
        );
        assert_eq!(
            varying_parts("mat2x3 @[2];", 31).unwrap().unwrap().1[3].1,
            "[1][1]"
        );
        assert_eq!(varying_parts("vec4 @;", 31), Ok(None));
        assert_eq!(varying_parts("vec4 @[N];", 31), Ok(None));
    }

    /// A varying splits within the locations the program has left (`room`: of the device's
    /// `max_inter_stage_shader_variables`, 31 on RADV, D3D12 and Metal): at the room it splits,
    /// one part past it is refused before any part is made (a size whose parts can't all be made,
    /// `[99999999999]`, is refused the same way), and a struct's parts count four components each.
    #[test]
    fn the_split_of_a_varying_stops_at_the_room_left() {
        let parts = varying_parts("float @[31];", 31).unwrap().unwrap().1;
        assert_eq!(parts.len(), 31);
        assert_eq!(parts[30].1, "[30]");
        assert_eq!(
            varying_parts("float @[32];", 31),
            Err(varyings::TooManyParts)
        );
        assert_eq!(
            varying_parts("float @[4][8];", 31),
            Err(varyings::TooManyParts)
        );
        assert_eq!(varying_parts("mat4 @[8];", 31), Err(varyings::TooManyParts));
        assert_eq!(
            varying_parts("float @[99999999999];", 31),
            Err(varyings::TooManyParts)
        );
        let structs = std::collections::HashMap::from([
            (
                "S".to_owned(),
                vec![("float".to_owned(), "a[124]".to_owned())],
            ),
            (
                "T".to_owned(),
                vec![("float".to_owned(), "a[125]".to_owned())],
            ),
            (
                "V".to_owned(),
                vec![("vec4".to_owned(), "a[31]".to_owned())],
            ),
            // Structs inside themselves can't travel: refused once a path is longer than any
            // without one, not by a stack overflow.
            (
                "R".to_owned(),
                vec![
                    ("float".to_owned(), "x".to_owned()),
                    ("R".to_owned(), "r".to_owned()),
                ],
            ),
            ("Q".to_owned(), vec![("Q".to_owned(), "q".to_owned())]),
            // No leaves at all: its elements still take steps, which run out.
            ("E".to_owned(), vec![]),
        ]);
        let parts = struct_parts("S @;", &structs, 31).unwrap().unwrap();
        assert_eq!(parts.len(), 31);
        assert_eq!(parts[30].1[3].1, ".a[123]");
        assert_eq!(
            struct_parts("T @;", &structs, 31),
            Err(varyings::TooManyParts)
        );
        assert_eq!(
            struct_parts("V @;", &structs, 31).unwrap().unwrap().len(),
            31
        );
        assert_eq!(
            struct_parts("V @;", &structs, 30),
            Err(varyings::TooManyParts)
        );
        assert_eq!(struct_parts("R @;", &structs, 31), Ok(None));
        assert_eq!(struct_parts("Q @;", &structs, 31), Ok(None));
        assert_eq!(
            struct_parts("E @[99999999999];", &structs, 31),
            Err(varyings::TooManyParts)
        );
    }

    #[test]
    fn the_prepass_output_goes_past_the_varyings() {
        let vars = (0..16)
            .map(|i| format!("varying vec4 v{i};\n"))
            .collect::<String>();
        let writes = (0..16)
            .map(|i| format!("    v{i} = vec4(1.0);\n"))
            .collect::<String>();
        let reads = (0..16).map(|i| format!(" + v{i}")).collect::<String>();
        let vsh = format!(
            "#version 120\n{vars}void main() {{\n    gl_Position = ftransform();\n{writes}}}\n"
        );
        let fsh =
            format!("#version 120\n{vars}void main() {{ gl_FragColor = vec4(0.0){reads}; }}\n");
        let pack = Pack::from_zip_bytes(
            "P.zip",
            zip(&[
                ("shaders/gbuffers_terrain.vsh", vsh.as_str()),
                ("shaders/gbuffers_terrain.fsh", fsh.as_str()),
            ]),
        )
        .unwrap();
        let m = Macros::standard();
        let game = GbuffersInputs {
            body: "    hz_Vertex = vec4(0.0, 0.0, 0.0, 1.0);\n".into(),
            after: "    hz_prepass_uv = hz_MultiTexCoord0.xy;\n".into(),
            prepass_uv: true,
            ..Default::default()
        };
        let p = translate_gbuffers(
            &preprocess(&pack, "gbuffers_terrain.vsh", &m),
            &preprocess(&pack, "gbuffers_terrain.fsh", &m),
            Target::Buffers,
            &game,
            // Sixteen varyings fill the default 16 locations; the prepass's goes past them.
            crate::post::DEVICELESS_INTERFACE_LIMITS,
        )
        .unwrap_or_else(|e| panic!("{e:?}"));
        assert_eq!(p.interface.prepass_uv, Some(16));
    }

    #[test]
    fn sized_array_types_initialize_globals() {
        let fsh = "#version 400\nuniform float k;\nivec3[2] offsets = ivec3[](ivec3(1, 0, 0), ivec3(0, int(k), 0));\n\
                   out vec4 c;\nvoid main() { c = vec4(offsets[1], 1.0); }\n";
        program(
            &[("composite.vsh", VSH_120), ("composite.fsh", fsh)],
            Target::Buffers,
        )
        .unwrap_or_else(|e| panic!("{e:?}"));
    }

    #[test]
    fn struct_varyings_travel_packed() {
        let lib = "struct Light { vec3 color; float power; int id; mat2 m; float k[2]; };\n";
        let vsh = "#version 400\n#include \"/lib.glsl\"\nflat out Light light;\nvoid main() {\n    \
                   gl_Position = ftransform();\n    light.color = vec3(1.0);\n    light.id = 2;\n}\n";
        let fsh = "#version 400\n#include \"/lib.glsl\"\nflat in Light light;\nout vec4 c;\n\
                   void main() { c = vec4(light.color * light.power * light.m[1].x * light.k[1], float(light.id)); }\n";
        let p = program(
            &[
                ("lib.glsl", lib),
                ("composite.vsh", vsh),
                ("composite.fsh", fsh),
            ],
            Target::Buffers,
        )
        .unwrap_or_else(|e| panic!("{e:?}"));
        // color and power, the matrix's columns, the array, and the int: four slots.
        let inputs = p.fragment.entry_points[0].function.arguments.len();
        assert_eq!(inputs, 4, "{inputs} inputs");
        let structs = std::collections::HashMap::from([(
            "S".to_owned(),
            vec![
                ("vec3".to_owned(), "a".to_owned()),
                ("int".to_owned(), "i".to_owned()),
                ("float".to_owned(), "b[2]".to_owned()),
            ],
        )]);
        assert_eq!(
            struct_parts("S @;", &structs, 31).unwrap().unwrap(),
            [
                (
                    "vec4 @;".to_owned(),
                    vec![
                        (".xyz".to_owned(), ".a".to_owned()),
                        (".w".to_owned(), ".b[0]".to_owned())
                    ]
                ),
                (
                    "flat int @;".to_owned(),
                    vec![(String::new(), ".i".to_owned())]
                ),
                (
                    "float @;".to_owned(),
                    vec![(String::new(), ".b[1]".to_owned())]
                ),
            ]
        );
        let bools = std::collections::HashMap::from([(
            "B".to_owned(),
            vec![("bool".to_owned(), "b".to_owned())],
        )]);
        assert_eq!(struct_parts("B @;", &bools, 31), Ok(None));
    }

    #[test]
    fn vulkan_type_names_are_free_names() {
        let fsh = "#version 400\nuniform sampler2D colortex0;\nout vec4 c;\n\
                   vec4 fetch(sampler2D sampler, vec2 p) { return texture(sampler, p); }\n\
                   void main() { float texture2D = 1.0; c = fetch(colortex0, vec2(0.5)) * texture2D; }\n";
        program(
            &[("composite.vsh", VSH_120), ("composite.fsh", fsh)],
            Target::Buffers,
        )
        .unwrap_or_else(|e| panic!("{e:?}"));
    }

    #[test]
    fn gathers_and_vertex_texture_reads_translate() {
        let vsh = "#version 400\nuniform sampler2D colortex1;\nout vec3 tint;\nvoid main() {\n    \
                   gl_Position = ftransform();\n    tint = texture(colortex1, vec2(0.5)).rgb;\n}\n";
        let fsh = "#version 400\nuniform sampler2D colortex1;\nuniform sampler2D depthtex0;\nin vec3 tint;\nout vec4 c;\n\
                   struct S { float k[2]; };\n\
                   void main() {\n    const S s = S(float[2](1.0, 2.0));\n    \
                   vec4 d = textureGather(depthtex0, vec2(0.5)) + textureGather(colortex1, vec2(0.5), 3);\n    \
                   c = vec4(tint * vec3(d.x > 0.5) * s.k[1], float(ivec2(d.xy) % 2));\n}\n";
        program(
            &[("composite.vsh", vsh), ("composite.fsh", fsh)],
            Target::Buffers,
        )
        .unwrap_or_else(|e| panic!("{e:?}"));
    }

    #[test]
    fn fields_and_elements_as_out_arguments_write_spirv() {
        let fsh = "#version 330\nstruct S { float a; vec2 b; };\nvoid f(out float x) { x = 0.5; }\n\
                   void main() { S s; float arr[2]; f(s.a); f(arr[1]); f(s.b.y);\n\
                   gl_FragData[0] = vec4(s.a, arr[1], s.b.y, 1.0); }\n";
        let p = program(
            &[("composite.vsh", VSH_120), ("composite.fsh", fsh)],
            Target::Buffers,
        )
        .unwrap_or_else(|e| panic!("{e:?}"));
        for module in [&p.vertex, &p.fragment] {
            let info = Validator::new(ValidationFlags::all(), Capabilities::all())
                .validate(module)
                .unwrap();
            let entry = &module.entry_points[0];
            let pipeline = naga::back::spv::PipelineOptions {
                shader_stage: entry.stage,
                entry_point: entry.name.clone(),
            };
            naga::back::spv::write_vec(module, &info, &Default::default(), Some(&pipeline))
                .unwrap();
        }
    }

    /// `textureGatherOffsets` (GLSL 4.60, 8.9.4), which naga lacks: offsets from a `const`
    /// array or a constructor, a component, an unsigned texture and the depth compare form, in a
    /// pack function that takes the sampler too; every form must reach SPIR-V.
    #[test]
    fn shadow_depth_reads_through_a_plain_sampler_translate() {
        // One function given a colour buffer and a shadow depth, direct reads with a level, a
        // texel offset and a projection, and a local named like a depth sampler elsewhere.
        let fsh = "#version 330 compatibility\nuniform sampler2D colortex0;\n\
                   uniform sampler2D shadowtex1;\nuniform sampler2D shadow;\n\
                   vec4 tap(sampler2D s, vec2 p) {\n    \
                   return texture2D(s, p) + texture2DLod(s, p, 0.0) + texture2DProj(s, vec3(p, 1.0));\n}\n\
                   float lit(vec2 p) { float shadow = texture2D(shadowtex1, p).r; return shadow * 0.5; }\n\
                   void main() {\n    vec2 uv = gl_FragCoord.xy / 64.0;\n    \
                   gl_FragData[0] = tap(colortex0, uv) + tap(shadowtex1, uv) + texture(shadow, uv)\n        \
                   + textureOffset(shadow, uv, ivec2(1, 0)) + textureProj(shadow, vec4(uv, 0.0, 1.0))\n        \
                   + vec4(lit(uv));\n}\n";
        let p = program(
            &[("composite.vsh", VSH_120), ("composite.fsh", fsh)],
            Target::Buffers,
        )
        .unwrap_or_else(|e| panic!("{e:?}"));
        let info = Validator::new(ValidationFlags::all(), Capabilities::all())
            .validate(&p.fragment)
            .unwrap();
        let entry = &p.fragment.entry_points[0];
        let pipeline = naga::back::spv::PipelineOptions {
            shader_stage: entry.stage,
            entry_point: entry.name.clone(),
        };
        naga::back::spv::write_vec(&p.fragment, &info, &Default::default(), Some(&pipeline))
            .unwrap();
    }

    #[test]
    fn texture_gather_offsets_translate() {
        let fsh = "#version 430\nuniform sampler2D colortex0;\nuniform usampler2D colortex5;\n\
                   uniform sampler2DShadow shadowtex0;\nout vec4 c;\n\
                   const ivec2 ring[4] = ivec2[4](ivec2(-1, 0), ivec2(1, 0), ivec2(0, -1), ivec2(0, 1));\n\
                   float edge(sampler2D s, vec2 uv) { return textureGatherOffsets(s, uv, ring, 3).x; }\n\
                   void main() {\n    vec2 uv = gl_FragCoord.xy / 64.0;\n    \
                   vec4 a = textureGatherOffsets(colortex0, uv, ring);\n    \
                   uvec4 b = textureGatherOffsets(colortex5, uv,\n        \
                   ivec2[4](ivec2(0), ivec2(2, 0), ivec2(0, 2), ivec2(2)), 1);\n    \
                   vec4 d = textureGatherOffsets(shadowtex0, uv, 0.5, ring);\n    \
                   c = a + vec4(b) + d + edge(colortex0, uv);\n}\n";
        let p = program(
            &[("composite.vsh", VSH_120), ("composite.fsh", fsh)],
            Target::Buffers,
        )
        .unwrap_or_else(|e| panic!("{e:?}"));
        let info = Validator::new(ValidationFlags::all(), Capabilities::all())
            .validate(&p.fragment)
            .unwrap();
        let entry = &p.fragment.entry_points[0];
        let pipeline = naga::back::spv::PipelineOptions {
            shader_stage: entry.stage,
            entry_point: entry.name.clone(),
        };
        naga::back::spv::write_vec(&p.fragment, &info, &Default::default(), Some(&pipeline))
            .unwrap();
        // A program that doesn't call it gets none of it.
        let plain = program(
            &[
                ("composite.vsh", VSH_120),
                (
                    "composite.fsh",
                    "#version 120\nvoid main() { gl_FragColor = vec4(1.0); }\n",
                ),
            ],
            Target::Buffers,
        )
        .unwrap();
        assert!(
            !plain
                .fragment
                .functions
                .iter()
                .any(|(_, f)| f.name.as_deref() == Some("hz_textureGatherOffsets"))
        );
    }

    /// `textureQueryLod` (GLSL 4.60, 8.9.1), which naga lacks, on 2D, 3D and integer samplers
    /// and through a pack function that takes the sampler: every form reaches SPIR-V, and a
    /// program that doesn't call it gets none of it.
    #[test]
    fn texture_query_lod_translates() {
        let fsh = "#version 430\nuniform sampler2D colortex0;\nuniform sampler3D lut;\n\
                   uniform usampler2D colortex5;\nout vec4 c;\n\
                   float level(sampler2D s, vec2 uv) { return textureQueryLod(s, uv).x; }\n\
                   void main() {\n    vec2 uv = gl_FragCoord.xy / 64.0;\n    \
                   vec2 a = textureQueryLod(colortex0, uv);\n    \
                   vec2 b = textureQueryLod(lut, vec3(uv, 0.5));\n    \
                   vec2 d = textureQueryLod(colortex5, uv);\n    \
                   c = vec4(a + b + d, level(colortex0, uv), 1.0);\n}\n";
        let p = program(
            &[("composite.vsh", VSH_120), ("composite.fsh", fsh)],
            Target::Buffers,
        )
        .unwrap_or_else(|e| panic!("{e:?}"));
        let info = Validator::new(ValidationFlags::all(), Capabilities::all())
            .validate(&p.fragment)
            .unwrap();
        let entry = &p.fragment.entry_points[0];
        let pipeline = naga::back::spv::PipelineOptions {
            shader_stage: entry.stage,
            entry_point: entry.name.clone(),
        };
        naga::back::spv::write_vec(&p.fragment, &info, &Default::default(), Some(&pipeline))
            .unwrap();
        let plain = program(
            &[
                ("composite.vsh", VSH_120),
                (
                    "composite.fsh",
                    "#version 120\nvoid main() { gl_FragColor = vec4(1.0); }\n",
                ),
            ],
            Target::Buffers,
        )
        .unwrap();
        assert!(
            !plain
                .fragment
                .functions
                .iter()
                .any(|(_, f)| f.name.as_deref() == Some("hz_textureQueryLod"))
        );
    }

    /// A `return` with code after it in its block (Miniature's hand: `#ifdef GBUFFERS_HAND
    /// return 0.5 * diffuse; #endif` and the rest of the function), which naga's frontend
    /// leaves half-built.
    #[test]
    fn early_returns_with_values_translate() {
        let fsh = "#version 120\nuniform sampler2D shadowtex1;\nuniform mat4 shadowModelView;\n\
                   float len2(vec3 v) { return dot(v, v); }\n\
                   float f(float d, vec3 p) {\n    d *= 2.0;\n    return 0.5 * d;\n    \
                   vec3 q = p * len2(p);\n    vec4 v = shadowModelView * vec4(q, 1.0);\n    \
                   if (dot(q, q) < 4.0 && d > 0.0 && v.z < 1.0) {\n        \
                   float s = texture2D(shadowtex1, v.st).x;\n        return d * s / shadowModelView[2].z;\n    }\n    \
                   return d;\n}\nvoid main() { gl_FragColor = vec4(f(0.5, vec3(1.0))); }\n";
        program(
            &[("composite.vsh", VSH_120), ("composite.fsh", fsh)],
            Target::Buffers,
        )
        .unwrap_or_else(|e| panic!("{e:?}"));
    }

    /// A non-void function whose only `return` has unreachable code after it and no trailing
    /// return at the end of the block (which naga would otherwise end with `return;` without a value).
    #[test]
    fn early_return_without_trailing_return_translates() {
        let fsh = "#version 120\n\
                   vec3 exposure(vec3 color) {\n    return color * 3.5;\n    int x = 1;\n}\n\
                   void main() { gl_FragColor = vec4(exposure(vec3(1.0)), 1.0); }\n";
        program(
            &[("composite.vsh", VSH_120), ("composite.fsh", fsh)],
            Target::Buffers,
        )
        .unwrap_or_else(|e| panic!("{e:?}"));
    }

    /// GLSL's `dot` and `normalize` take a `float` too (genType); naga's take vectors only. A
    /// pack's own `dot` is kept.
    #[test]
    fn scalar_dot_and_normalize_translate() {
        let fsh = "#version 330\nuniform float k;\nout vec4 c;\n\
                   void main() { c = vec4(dot(k, 2.0), normalize(k - 0.5), dot(vec2(k), vec2(1.0)), 1.0); }\n";
        let own = "#version 330\nuniform float k;\nout vec4 c;\nfloat dot(float a, float b) { return a + b; }\n\
                   void main() { c = vec4(dot(k, 2.0)); }\n";
        for fsh in [fsh, own] {
            program(
                &[("composite.vsh", VSH_120), ("composite.fsh", fsh)],
                Target::Buffers,
            )
            .unwrap_or_else(|e| panic!("{fsh}: {e:?}"));
        }
    }

    /// GL_AMD_shader_trinary_minmax adds `min3`, `max3` and `mid3` for genType, genIType and
    /// genUType; naga has none of them. A pack's own `max3` is kept, with or without the
    /// extension (glslangValidator takes both).
    #[test]
    fn trinary_min_max_translate() {
        let ext = "#extension GL_AMD_shader_trinary_minmax : require\n";
        let calls = "uniform float k;\nuniform int i;\nuniform uint u;\nout vec4 c;\n\
                     void main() {\n    vec3 v = vec3(k, 0.5, 0.25);\n    \
                     float f = min3(k, 0.5, 0.25) + max3(v.xy, v.yz, v.zx).y + mid3(v, v.yzx, v.zxy).z\n        \
                     + mid3(vec4(k), vec4(0.5), vec4(1.0)).w;\n    \
                     ivec2 n = max3(ivec2(i), ivec2(2), ivec2(-1)) + ivec2(mid3(i, 3, 7), min3(ivec4(i), ivec4(1), ivec4(2)).x);\n    \
                     uvec3 m = min3(uvec3(u), uvec3(2u), uvec3(9u)) + mid3(u, 4u, 8u) + max3(uvec4(u), uvec4(1u), uvec4(5u)).xyz;\n    \
                     c = vec4(f, float(n.x + n.y), float(m.x), mid3(1.0, 2.0, 3.0));\n}\n";
        let own = "uniform float k;\nout vec4 c;\n\
                   float max3(float a, float b, float c) { return max(a, max(b, c)); }\n\
                   void main() { c = vec4(max3(k, 0.5, 0.25)); }\n";
        for fsh in [
            format!("#version 330\n{ext}{calls}"),
            format!("#version 330\n{ext}{own}"),
            format!("#version 330\n{own}"),
        ] {
            program(
                &[("composite.vsh", VSH_120), ("composite.fsh", &fsh)],
                Target::Buffers,
            )
            .unwrap_or_else(|e| panic!("{fsh}: {e:?}"));
        }
        let csh = format!(
            "#version 430\n{ext}layout(local_size_x = 1) in;\n\
             layout(std430, binding = 0) buffer B {{ uvec2 data; }} b;\n\
             void main() {{ b.data = uvec2(max3(b.data.x, 2u, 3u), min3(b.data, uvec2(1u), uvec2(4u)).y); }}\n"
        );
        let pack = Pack::from_zip_bytes("P.zip", zip(&[("shaders/composite.csh", &csh)])).unwrap();
        translate_compute(&preprocess(&pack, "composite.csh", &Macros::standard()))
            .unwrap_or_else(|e| panic!("{e:?}"));
    }

    /// GLSL converts a returned value to the function's type (Kappa's `GetEmissionScale`):
    /// `return 1;` in a `float` function, an `int` or `ivec2` returned as `float` or `vec2`.
    #[test]
    fn returns_convert_to_the_function_type() {
        let fsh = "#version 330\nuniform int k;\nout vec4 c;\n\
                   float one() { return 1; }\nfloat twice(int a) { return a * 2 + 1; }\n\
                   vec2 cell() { ivec2 p = ivec2(k, 3); return p; }\n\
                   float unsigned_value() { uint u = 3u; return u; }\n\
                   float early(float x) {\n    if (x > 0.5) return 2;\n    return x;\n}\n\
                   void main() { c = vec4(one() + twice(k), cell(), unsigned_value() + early(0.7)); }\n";
        program(
            &[("composite.vsh", VSH_120), ("composite.fsh", fsh)],
            Target::Buffers,
        )
        .unwrap_or_else(|e| panic!("{e:?}"));
    }

    /// Returns that are an `if`'s branches, last in a function that returns a value (TAA's
    /// `ClipAABB` in BSL, Complementary and Solas): naga ends such tail blocks with a `return`
    /// of its own, which must not land in a guard of ours.
    #[test]
    fn returns_as_branches_stay_plain() {
        let fsh = "#version 120\nuniform float k;\n\
                   vec3 clip(vec3 a, vec3 b) {\n    vec3 d = b - a;\n    \
                   if (k > 1.0) return a + d / k;\n    else return b;\n}\n\
                   float pick(float x) {\n    if (x > 0.5) { return 1.0; }\n    return x;\n}\n\
                   void main() { gl_FragColor = vec4(clip(vec3(0.0), vec3(1.0)), pick(k)); }\n";
        program(
            &[("composite.vsh", VSH_120), ("composite.fsh", fsh)],
            Target::Buffers,
        )
        .unwrap_or_else(|e| panic!("{e:?}"));
    }

    /// A vertex stage that redeclares `gl_PerVertex` and whose block instance shares its name
    /// with a function's parameter: it still writes the position, and the
    /// block still reaches the fragment stage.
    #[test]
    fn a_per_vertex_redeclaration_and_a_parameter_named_like_the_instance() {
        let vsh = "#version 460\nout gl_PerVertex { vec4 gl_Position; };\n\
                   float luma(vec3 v) { return dot(v, vec3(0.3, 0.6, 0.1)); }\n\
                   out VertexData {\n    layout(location = 1, component = 0) vec2 coord;\n} v;\n\
                   void main() { v.coord = vec2(luma(vec3(1.0))); gl_Position = vec4(0.0, 0.0, 0.5, 1.0); }\n";
        let fsh = "#version 460\nin VertexData {\n    layout(location = 1, component = 0) vec2 coord;\n} v;\n\
                   /* RENDERTARGETS: 0 */\nlayout(location = 0) out vec4 c;\n\
                   void main() { c = vec4(v.coord, 0.0, 1.0); }\n";
        program(
            &[("composite.vsh", vsh), ("composite.fsh", fsh)],
            Target::Buffers,
        )
        .unwrap_or_else(|e| panic!("{e:?}"));
    }

    /// Interface blocks between the stages may give members their own interpolation (GLSL 4.60,
    /// 4.3.9; Shrimple's gbuffers programs): a `flat` member arrives flat.
    #[test]
    fn interface_block_members_keep_their_qualifiers() {
        let vsh = "#version 330 compatibility\nout VertexData {\n    flat int id;\n    vec2 uv;\n} vOut;\n\
                   void main() { gl_Position = ftransform(); vOut.id = 3; vOut.uv = vec2(0.5); }\n";
        let fsh = "#version 330 compatibility\nin VertexData {\n    flat int id;\n    vec2 uv;\n} vIn;\n\
                   void main() { gl_FragData[0] = vec4(float(vIn.id), vIn.uv, 1.0); }\n";
        let p = program(
            &[("composite.vsh", vsh), ("composite.fsh", fsh)],
            Target::Buffers,
        )
        .unwrap_or_else(|e| panic!("{e:?}"));
        let entry = &p.fragment.entry_points[0].function;
        let mut flats = 0;
        for arg in &entry.arguments {
            let bindings: Vec<&naga::Binding> = match &p.fragment.types[arg.ty].inner {
                naga::TypeInner::Struct { members, .. } => {
                    members.iter().filter_map(|m| m.binding.as_ref()).collect()
                }
                _ => arg.binding.iter().collect(),
            };
            for b in bindings {
                if let naga::Binding::Location {
                    interpolation: Some(naga::Interpolation::Flat),
                    ..
                } = b
                {
                    flats += 1;
                }
            }
        }
        assert_eq!(flats, 1, "one flat input, `id`");
    }

    /// A function that returns a value may reach its end without a `return` (GLSL 4.60, 6.1:
    /// the value is undefined): after a loop (Lux's `MaxIdx`), an `if` without `else`, a
    /// `switch` without `default`; it returns zero there. A function ending in its own
    /// `return` keeps it.
    #[test]
    fn functions_reaching_their_end_return_zero() {
        let fsh = "#version 330\nuniform int k;\nout vec4 c;\n\
                   struct S { float a; ivec2 b; };\n\
                   float after_loop(float x) {\n    for (int i = 0; i < 4; i++) {\n        \
                   if (x > float(i)) return float(i);\n    }\n}\n\
                   vec3 after_if(float x) { if (x > 0.5) return vec3(x); }\n\
                   int after_switch() { switch (k) { case 0: return 1; case 1: return 2; } }\n\
                   S after_struct(float x) { if (x > 0.5) { return S(x, ivec2(k)); } }\n\
                   float own(float x) { return x * 2.0; }\n\
                   void main() {\n    float x = float(k) * 0.25;\n    \
                   c = vec4(after_loop(x) + after_if(x).x, float(after_switch()), \
                   after_struct(x).a, own(x));\n}\n";
        let p = program(
            &[("composite.vsh", VSH_120), ("composite.fsh", fsh)],
            Target::Buffers,
        )
        .unwrap_or_else(|e| panic!("{e:?}"));
        let zero_returns = |name: &str| {
            let (_, f) = (p.fragment.functions.iter())
                .find(|(_, f)| f.name.as_deref() == Some(name))
                .unwrap_or_else(|| panic!("{name} missing"));
            fn count(f: &naga::Function, b: &naga::Block) -> usize {
                b.iter()
                    .map(|s| match s {
                        naga::Statement::Return { value: Some(v) } => matches!(
                            f.expressions[*v],
                            naga::Expression::ZeroValue(t) if Some(t) == f.result.as_ref().map(|r| r.ty)
                        )
                        .into(),
                        naga::Statement::Block(b) => count(f, b),
                        naga::Statement::If { accept, reject, .. } => {
                            count(f, accept) + count(f, reject)
                        }
                        naga::Statement::Switch { cases, .. } => {
                            cases.iter().map(|c| count(f, &c.body)).sum()
                        }
                        naga::Statement::Loop { body, continuing, .. } => {
                            count(f, body) + count(f, continuing)
                        }
                        _ => 0,
                    })
                    .sum()
            }
            count(f, &f.body)
        };
        for name in ["after_loop", "after_if", "after_switch", "after_struct"] {
            assert!(zero_returns(name) > 0, "{name}: its end returns no zero");
        }
        assert_eq!(zero_returns("own"), 0, "own: its own return was replaced");
    }

    /// A function may be declared again (GLSL 4.60, 6.1), before or after its definition: Bloop
    /// includes the same helper's prototype from two files.
    #[test]
    fn functions_declared_again_translate() {
        let fsh = "#version 330\nuniform float k;\nout vec4 c;\n\
                   float f(float x);\nfloat f(float x);\nvec2 g(vec2 v, float s);\n\
                   float f(float x) { return x * 2.0; }\nfloat f(float x);\n\
                   vec2 g(vec2 v, float s) { return v * s; }\nvec2 g(vec2 v,\n       float s);\n\
                   void main() { c = vec4(f(k), g(vec2(k), 3.0), 1.0); }\n";
        let p = program(
            &[("composite.vsh", VSH_120), ("composite.fsh", fsh)],
            Target::Buffers,
        )
        .unwrap_or_else(|e| panic!("{e:?}"));
        for name in ["f", "g"] {
            assert!(
                (p.fragment.functions.iter()).any(|(_, f)| f.name.as_deref() == Some(name)),
                "{name} missing"
            );
        }
    }

    /// A prototype declared again leaves the lines after it where they were: an error below it
    /// still names its own line.
    #[test]
    fn errors_after_a_prototype_declared_again_keep_their_line() {
        let fsh = "#version 330\nout vec4 c;\nfloat f(float x);\nfloat f(float x\n);\n\
                   float f(float x) { return x; }\nvoid main() { c = vec4(f(nowhere)); }\n";
        let errors = program(
            &[("composite.vsh", VSH_120), ("composite.fsh", fsh)],
            Target::Buffers,
        )
        .err()
        .expect("`nowhere` is not declared");
        assert!(
            errors
                .iter()
                .all(|e| e.line == 7 && e.message.contains("nowhere")),
            "{errors:?}"
        );
    }

    /// `if (c) return; else ...` keeps its `else`: the statements the translation guards with
    /// `if (true)` must not take an `else` that belongs to the pack's `if`.
    #[test]
    fn else_stays_with_its_if() {
        let fsh = "#version 120\nuniform float k;\n\
                   void g(inout float x) { if (k > 0.5) return; else x = 3.0; }\n\
                   float h(float x) { if (k > 0.5) return 1.0; else x = 2.0; return x; }\n\
                   void main() {\n    float x = 0.0;\n    g(x);\n    \
                   if (k > 0.9) discard; else x += h(x);\n    gl_FragColor = vec4(x);\n}\n";
        let p = program(
            &[("composite.vsh", VSH_120), ("composite.fsh", fsh)],
            Target::Buffers,
        )
        .unwrap_or_else(|e| panic!("{e:?}"));
        // Our guards are `if (true)`: one with an `else` took the pack's.
        fn guard_with_else(f: &naga::Function, body: &naga::Block) -> bool {
            body.iter().any(|s| match s {
                naga::Statement::If {
                    condition,
                    accept,
                    reject,
                } => {
                    let ours = matches!(
                        f.expressions[*condition],
                        naga::Expression::Literal(naga::Literal::Bool(true))
                    );
                    // naga ends a void function's tail blocks with a `return` of its own.
                    let pack_code = reject.iter().any(|s| {
                        !matches!(s, naga::Statement::Return { .. } | naga::Statement::Emit(_))
                    });
                    (ours && pack_code) || guard_with_else(f, accept) || guard_with_else(f, reject)
                }
                naga::Statement::Block(b) => guard_with_else(f, b),
                _ => false,
            })
        }
        for name in ["g", "h", "hz_main"] {
            let f = p
                .fragment
                .functions
                .iter()
                .find(|(_, f)| f.name.as_deref() == Some(name))
                .map(|(_, f)| f)
                .unwrap_or_else(|| panic!("{name} missing"));
            assert!(
                !guard_with_else(f, &f.body),
                "{name}: the pack's else moved into our if (true)"
            );
        }
    }

    #[test]
    fn a_pack_keeps_its_own_inverse() {
        let fsh = "#version 120\nuniform mat4 gbufferProjection;\n\
                   mat4 inverse(mat4 m) { return m; }\n\
                   void main() { gl_FragData[0] = inverse(gbufferProjection) * vec4(1.0); }\n";
        program(
            &[("composite.vsh", VSH_120), ("composite.fsh", fsh)],
            Target::Buffers,
        )
        .unwrap_or_else(|e| panic!("{e:?}"));
    }

    /// Outputs with `component` qualifiers share one location (GLSL 4.60, 4.4.2): one target
    /// at that location. The shapes glslangValidator rejects stay errors.
    #[test]
    fn outputs_sharing_a_location_by_component_are_one_target() {
        let fsh = "#version 440\nlayout(location = 0, component = 0) out float r;\n\
                   layout(location = 0, component = 1) out vec3 gba;\n\
                   layout(location = 1, component = 1) out uvec3 words;\n\
                   void main() { r = 0.0; gba = vec3(1.0, 0.0, 1.0); words = uvec3(1u); }\n";
        let p = program(
            &[("composite.vsh", VSH_120), ("composite.fsh", fsh)],
            Target::Buffers,
        )
        .unwrap_or_else(|e| panic!("{e:?}"));
        assert_eq!(p.interface.outputs, [0, 1]);
        let result = p.fragment.entry_points[0].function.result.as_ref().unwrap();
        let naga::TypeInner::Struct { members, .. } = &p.fragment.types[result.ty].inner else {
            panic!("two outputs are a struct");
        };
        let targets: Vec<_> = members
            .iter()
            .map(|m| (m.binding.clone(), p.fragment.types[m.ty].inner.clone()))
            .collect();
        assert_eq!(targets.len(), 2, "{targets:?}");
        for (location, scalar) in [(0, naga::Scalar::F32), (1, naga::Scalar::U32)] {
            assert!(
                targets.iter().any(|(binding, ty)| matches!(
                    binding,
                    Some(naga::Binding::Location { location: l, .. }) if *l == location
                ) && *ty
                    == naga::TypeInner::Vector {
                        size: naga::VectorSize::Quad,
                        scalar
                    }),
                "{targets:?}"
            );
        }
        for (outputs, name) in [
            (
                "layout(location = 0) out vec2 a; layout(location = 0, component = 1) out float b;",
                "b",
            ),
            (
                "layout(location = 0) out uint a; layout(location = 0, component = 1) out vec3 b;",
                "b",
            ),
            ("layout(location = 0, component = 2) out vec3 a;", "a"),
        ] {
            let fsh = format!("#version 440\n{outputs}\nvoid main() {{}}\n");
            let errors = program(
                &[("composite.vsh", VSH_120), ("composite.fsh", &fsh)],
                Target::Buffers,
            )
            .err()
            .unwrap_or_else(|| panic!("{outputs} translated"));
            assert!(
                errors
                    .iter()
                    .any(|e| e.message.contains(&format!("`{name}`"))),
                "{outputs}: {errors:?}"
            );
        }
    }

    #[test]
    fn narrow_outputs_widen_and_inverse_is_ours() {
        let fsh = "#version 400\nlayout(location = 0) out vec3 color;\nlayout(location = 1) out float depth;\n\
                   uniform mat4 gbufferProjection;\nuniform mat3 m3;\n\
                   void main() { color = (inverse(gbufferProjection) * vec4(1.0)).xyz * inverse(m3)[0]; depth = 0.5; }\n";
        let p = program(
            &[("composite.vsh", VSH_120), ("composite.fsh", fsh)],
            Target::Buffers,
        )
        .unwrap_or_else(|e| panic!("{e:?}"));
        let outputs: Vec<_> = p.fragment.entry_points[0]
            .function
            .result
            .iter()
            .flat_map(|r| match &p.fragment.types[r.ty].inner {
                naga::TypeInner::Struct { members, .. } => {
                    members.iter().map(|m| m.ty).collect::<Vec<_>>()
                }
                _ => vec![r.ty],
            })
            .map(|ty| p.fragment.types[ty].inner.clone())
            .collect();
        assert!(
            outputs.iter().all(|t| matches!(
                t,
                naga::TypeInner::Vector {
                    size: naga::VectorSize::Quad,
                    ..
                }
            )),
            "{outputs:?}"
        );
        assert!(p.fragment.functions.iter().all(|(_, f)| {
            f.expressions.iter().all(|(_, e)| {
                !matches!(
                    e,
                    naga::Expression::Math {
                        fun: naga::MathFunction::Inverse,
                        ..
                    }
                )
            })
        }));
    }

    /// A `shared` variable whose struct type has no name (GLSL 4.60, 4.1.8), as compute
    /// programs keep their work group's tiles.
    #[test]
    fn a_shared_struct_without_a_type_name_compiles() {
        let csh = "#version 460\nlayout(local_size_x = 8, local_size_y = 8) in;\n\
                   shared struct {\n    uint sum;\n    uint tile[gl_WorkGroupSize.x][gl_WorkGroupSize.y];\n} lds;\n\
                   layout(r32ui) uniform uimage2D colorimg4;\nvoid main() {\n    \
                   lds.tile[gl_LocalInvocationID.x][gl_LocalInvocationID.y] = gl_LocalInvocationIndex;\n    \
                   barrier();\n    imageStore(colorimg4, ivec2(gl_GlobalInvocationID.xy), uvec4(lds.tile[1][1]));\n}\n";
        let pack = Pack::from_zip_bytes("P.zip", zip(&[("shaders/deferred_a.csh", csh)])).unwrap();
        translate_compute(&preprocess(&pack, "deferred_a.csh", &Macros::standard()))
            .unwrap_or_else(|e| panic!("{e:?}"));
    }

    #[test]
    fn buffer_blocks_bind_at_their_binding() {
        let csh = "#version 430\nlayout(local_size_x = 1) in;\n\
                   layout(std430, binding = 2) readonly restrict buffer Lights { uint count; vec4 data[]; } lights;\n\
                   layout(std430, binding = 5) buffer Counts { uint n[]; };\n\
                   void main() { n[0] = 1u; }\n";
        let pack = Pack::from_zip_bytes("P.zip", zip(&[("shaders/deferred_a.csh", csh)])).unwrap();
        let c = translate_compute(&preprocess(&pack, "deferred_a.csh", &Macros::standard()))
            .unwrap_or_else(|e| panic!("{e:?}"));
        assert_eq!(c.interface.buffers, [2, 5]);
        let missing = "#version 430\nlayout(local_size_x = 1) in;\nlayout(std430) buffer B { uint n; };\nvoid main() {}\n";
        let pack =
            Pack::from_zip_bytes("P.zip", zip(&[("shaders/deferred_a.csh", missing)])).unwrap();
        let errors = translate_compute(&preprocess(&pack, "deferred_a.csh", &Macros::standard()))
            .err()
            .unwrap();
        assert!(errors[0].message.contains("needs a binding"), "{errors:?}");
    }

    /// A buffer block without a `set` binds in set 4 at its binding, a block or member the pack
    /// names `set` included, and a uniform block of the pack at an SSBO's binding stays in set 0.
    #[test]
    fn buffer_blocks_and_a_packs_uniform_block_keep_their_bindings() {
        let csh = "#version 430\nlayout(local_size_x = 1) in;\nuniform float frameTime;\n\
                   layout(std430, binding = 0) buffer A { float a[]; } ga;\n\
                   layout(std430, binding = 5) buffer F { float f[]; } gf;\n\
                   layout(std140, binding = 5) uniform U { float u; } gu;\n\
                   layout(std430, binding = 2) buffer set { float set; float s[]; } gs;\n\
                   void main() { ga.a[0] = gf.f[0] + gu.u + gs.set + gs.s[0] + frameTime; }\n";
        let pack = Pack::from_zip_bytes("P.zip", zip(&[("shaders/deferred_a.csh", csh)])).unwrap();
        let c = translate_compute(&preprocess(&pack, "deferred_a.csh", &Macros::standard()))
            .unwrap_or_else(|e| panic!("{e:?}"));
        assert_eq!(c.interface.buffers, [0, 2, 5]);
        let bound = |name: &str| {
            (c.module.global_variables.iter())
                .find(|(_, g)| g.name.as_deref() == Some(name))
                .and_then(|(_, g)| g.binding)
                .map(|b| (b.group, b.binding))
        };
        assert_eq!(
            ["ga", "gf", "gu", "gs"].map(bound),
            [Some((4, 0)), Some((4, 5)), Some((0, 5)), Some((4, 2))]
        );
    }

    /// A `set` in a buffer block's layout, wherever the pack writes it, refuses the program with
    /// an error at the block's line naming the block: GLSL 4.60.8, 4.4.5 makes `set` a
    /// compile-time error when not targeting an API with descriptor sets, and packs target
    /// OpenGL (spec rev 1, line 810).
    #[test]
    fn a_buffer_block_naming_a_set_is_refused_with_its_name() {
        let forms = [
            ("layout(std430, set = 1, binding = 1) buffer B", "B"),
            ("layout(std430, binding = 3, set = 2) buffer C", "C"),
            (
                "layout(std430, set = 1, set = 2, binding = 6) buffer D",
                "D",
            ),
            ("layout(set = 1) layout(std430, binding = 7) buffer E", "E"),
            ("layout(std430, binding = 4, set = 4) buffer G", "G"),
            ("layout(std430, binding = 3)\nlayout(set = 0) buffer H", "H"),
        ];
        for (layout, name) in forms {
            let csh = format!(
                "#version 430\nlayout(local_size_x = 1) in;\n\
                 layout(std430, binding = 0) buffer A {{ float a[]; }} ga;\n\
                 {layout} {{ float b[]; }} gb;\n\
                 void main() {{ ga.a[0] = gb.b[0]; }}\n"
            );
            let pack =
                Pack::from_zip_bytes("P.zip", zip(&[("shaders/deferred_a.csh", &csh)])).unwrap();
            let errors =
                translate_compute(&preprocess(&pack, "deferred_a.csh", &Macros::standard()))
                    .err()
                    .unwrap_or_else(|| panic!("{layout} translated"));
            let [error] = &errors[..] else {
                panic!("{layout}: {errors:?}");
            };
            // The line of the `set`: the 4th of the file, or the 5th where the layout is split.
            let line = if layout.contains('\n') { 5 } else { 4 };
            assert_eq!(
                (error.file.as_str(), error.line),
                ("deferred_a.csh", line),
                "{layout}"
            );
            assert!(error.message.contains(&format!("`{name}`")), "{error:?}");
        }
        // In a composite program's fragment stage, the same: one error at the fragment file's
        // line, naming the block.
        let fsh = "#version 430 compatibility\n\
                   layout(std430, binding = 3, set = 2) buffer C { vec4 c[]; } gc;\n\
                   void main() { gl_FragData[0] = gc.c[0]; }\n";
        let errors = program(
            &[("composite.vsh", VSH_120), ("composite.fsh", fsh)],
            Target::Buffers,
        )
        .err()
        .expect("the fragment stage's `set` refuses the program");
        let [error] = &errors[..] else {
            panic!("{errors:?}");
        };
        assert_eq!((error.file.as_str(), error.line), ("composite.fsh", 2));
        assert!(error.message.contains("`C`"), "{error:?}");
        // Without its binding, the block gets both errors: the `set` one naming it, and the one
        // the same block without its `set` gets.
        let refused = |layout: &str| {
            let csh = format!(
                "#version 430\nlayout(local_size_x = 1) in;\n\
                 {layout} buffer B {{ float b[]; }} gb;\n\
                 void main() {{ gb.b[0] = 1.0; }}\n"
            );
            let pack =
                Pack::from_zip_bytes("P.zip", zip(&[("shaders/deferred_a.csh", &csh)])).unwrap();
            translate_compute(&preprocess(&pack, "deferred_a.csh", &Macros::standard()))
                .err()
                .unwrap_or_else(|| panic!("{layout} translated"))
        };
        let unbound = refused("layout(std430)");
        let [unbound] = &unbound[..] else {
            panic!("{unbound:?}");
        };
        let both = refused("layout(std430, set = 1)");
        let [set, binding] = &both[..] else {
            panic!("{both:?}");
        };
        assert_eq!((set.file.as_str(), set.line), ("deferred_a.csh", 3));
        assert!(set.message.contains("`B`"), "{set:?}");
        assert_ne!(set.message, unbound.message);
        assert_eq!(binding, unbound);
    }

    #[test]
    fn atomics_on_shared_vector_components_compile() {
        let csh = "#version 430\nlayout(local_size_x = 4) in;\nshared ivec4 sums;\nshared uvec2 lights[8];\n\
                   layout(r32i) uniform iimage2D colorimg5;\nvoid main() {\n    \
                   if (gl_LocalInvocationIndex == 0u) sums = ivec4(0);\n    barrier();\n    \
                   atomicAdd(sums.y, 1);\n    atomicMax(lights[gl_LocalInvocationIndex].x, 2u);\n    \
                   sums += ivec4(1);\n    lights[gl_LocalInvocationIndex] += uvec2(1u);\n    \
                   uvec2 l = lights[gl_LocalInvocationIndex];\n    barrier();\n    \
                   imageStore(colorimg5, ivec2(0), ivec4(sums.y + int(lights[1].x + l.y)));\n}\n";
        let pack = Pack::from_zip_bytes("P.zip", zip(&[("shaders/deferred_a.csh", csh)])).unwrap();
        translate_compute(&preprocess(&pack, "deferred_a.csh", &Macros::standard()))
            .unwrap_or_else(|e| panic!("{e:?}"));
    }

    /// The std430 offsets of the members of the buffer block at `binding`, by the names the
    /// pack gave them (a split vector's `_hz` dropped, our padding left out), and its size.
    fn buffer_layout(module: &naga::Module, binding: u32) -> (Vec<(String, u32)>, u32) {
        let (_, global) = module
            .global_variables
            .iter()
            .find(|(_, g)| g.binding.as_ref().is_some_and(|b| b.binding == binding))
            .expect("the block");
        let ty = &module.types[global.ty];
        let naga::TypeInner::Struct { members, span } = &ty.inner else {
            panic!("{ty:?}");
        };
        let members = members
            .iter()
            .filter_map(|m| {
                let name = m.name.as_deref()?;
                (!name.starts_with("hz_pad_"))
                    .then(|| (name.trim_end_matches("_hz").to_owned(), m.offset))
            })
            .collect();
        (members, *span)
    }

    /// Atomic functions on a component of a buffer block's vector, which GLSL 4.60 8.11 allows
    /// (our probe pack's shape, in a composite vertex stage): the program translates, and the
    /// block keeps the std430 layout the fragment stage, which uses no atomics, gives it.
    #[test]
    fn atomics_on_buffer_vector_components_compile_and_keep_the_layout() {
        let block = "layout(std430, binding = 2) restrict buffer probeSums { uint n; uvec2 a; uvec3 c[2]; uint m; uvec2 b; } sums;\n";
        let vsh = format!(
            "#version 430 compatibility\n{block}out vec2 uv;\nvoid main() {{\n    \
             atomicAdd(sums.a.x, 1u);\n    atomicMax(sums.b.y, uint(gl_VertexID));\n    \
             atomicOr(sums.c[gl_VertexID & 1].z, 2u);\n    sums.a += uvec2(1u);\n    \
             uv = vec2(sums.a.y + sums.c[1].x, sums.c.length());\n    gl_Position = ftransform();\n}}\n"
        );
        let fsh = format!(
            "#version 430 compatibility\n{block}in vec2 uv;\nvoid main() {{\n    \
             gl_FragData[0] = vec4(vec2(sums.a), vec2(sums.b)) + uv.x + float(sums.m + sums.c[0].z);\n}}\n"
        );
        let p = program(
            &[("composite.vsh", &vsh), ("composite.fsh", &fsh)],
            Target::Buffers,
        )
        .unwrap_or_else(|e| panic!("{e:?}"));
        let expected: Vec<(String, u32)> = [("n", 0), ("a", 8), ("c", 16), ("m", 48), ("b", 56)]
            .map(|(n, o)| (n.to_owned(), o))
            .into();
        assert_eq!(buffer_layout(&p.fragment, 2), (expected.clone(), 64));
        assert_eq!(buffer_layout(&p.vertex, 2), (expected, 64));
    }

    /// `.length()` of a runtime-sized array in a named buffer block translates: naga's validator
    /// refused the load its frontend makes there.
    #[test]
    fn the_length_of_a_named_blocks_runtime_array_translates() {
        let csh = "#version 430\nlayout(local_size_x = 1) in;\n\
                   struct Point { vec4 at; };\n\
                   layout(std430, binding = 1) buffer Points { int n; Point p[]; } points;\n\
                   layout(std430, binding = 2) buffer Counts { float f[]; } counts;\n\
                   void main() {\n    int n = points.p.length();\n    \
                   counts.f[0] = float(n + counts.f.length());\n}\n";
        let pack = Pack::from_zip_bytes("P.zip", zip(&[("shaders/deferred_a.csh", csh)])).unwrap();
        translate_compute(&preprocess(&pack, "deferred_a.csh", &Macros::standard()))
            .unwrap_or_else(|e| panic!("{e:?}"));
    }

    /// A block without an instance name: its member is named alone.
    #[test]
    fn atomics_on_vector_components_of_an_unnamed_buffer_block_compile() {
        let csh = "#version 430\nlayout(local_size_x = 4) in;\n\
                   layout(std430, binding = 1) buffer Counts { ivec4 counts; };\n\
                   void main() {\n    atomicAdd(counts.w, 1);\n    ivec4 c = counts;\n    counts = c + 1;\n}\n";
        let pack = Pack::from_zip_bytes("P.zip", zip(&[("shaders/deferred_a.csh", csh)])).unwrap();
        translate_compute(&preprocess(&pack, "deferred_a.csh", &Macros::standard()))
            .unwrap_or_else(|e| panic!("{e:?}"));
    }

    /// Atomic functions on a component of a shared vector, whatever its declaration: alone, in a
    /// declaration of several names, a member of a shared struct (with whole-vector stores and
    /// reads, or atomics only). The forms of #9085's probe; glslang accepts all of them.
    #[test]
    fn atomics_on_shared_vector_components_compile_in_lists_and_structs() {
        let forms = [
            (
                "shared ivec3 mn;\nshared ivec3 mx;\n",
                "atomicMin(mn.x, i);\n    atomicMax(mx.x, i);",
            ),
            (
                "shared ivec3 mn, mx;\n",
                "atomicMin(mn.x, i);\n    atomicMax(mx.x, i);",
            ),
            (
                "shared struct { ivec3 mn; uint other; } sh;\n",
                "if (i == 0) sh.mn = ivec3(1000);\n    barrier();\n    atomicMin(sh.mn.x, i);\n    \
                 barrier();\n    ivec3 r = sh.mn;\n    sh.other = uint(r.x);",
            ),
            (
                "shared struct { ivec3 mn; uint other; } sh;\n",
                "atomicMin(sh.mn.x, i);",
            ),
        ];
        for (decl, body) in forms {
            let csh = format!(
                "#version 460 core\nlayout(local_size_x = 8) in;\n{decl}void main() {{\n    \
                 int i = int(gl_LocalInvocationIndex);\n    {body}\n}}\n"
            );
            let pack =
                Pack::from_zip_bytes("P.zip", zip(&[("shaders/deferred_a.csh", &csh)])).unwrap();
            let p = translate_compute(&preprocess(&pack, "deferred_a.csh", &Macros::standard()))
                .unwrap_or_else(|e| panic!("{csh}\n{e:?}"));
            // The struct keeps its other member; the vector's components are atomic.
            if decl.contains("struct") {
                let (_, sh) = p
                    .module
                    .global_variables
                    .iter()
                    .find(|(_, g)| g.space == naga::AddressSpace::WorkGroup)
                    .expect("the shared struct");
                let naga::TypeInner::Struct { members, .. } = &p.module.types[sh.ty].inner else {
                    panic!("{:?}", p.module.types[sh.ty]);
                };
                let inner = |m: &naga::StructMember| p.module.types[m.ty].inner.clone();
                let [mn, other] = &members[..] else {
                    panic!("{members:?}")
                };
                let naga::TypeInner::Array { base, size, .. } = inner(mn) else {
                    panic!("{mn:?}")
                };
                assert_eq!(size, naga::ArraySize::Constant(3.try_into().unwrap()));
                assert!(matches!(
                    p.module.types[base].inner,
                    naga::TypeInner::Atomic(naga::Scalar::I32)
                ));
                assert!(matches!(
                    inner(other),
                    naga::TypeInner::Scalar(naga::Scalar::U32)
                ));
            }
        }
    }

    /// A stage's `#version` may come from a header it includes: the program is that version
    /// (`shared` is a keyword in GLSL 4.30, not a name to rename).
    #[test]
    fn the_version_may_come_from_an_included_header() {
        let csh = "#include \"/prelude/core.glsl\"\nlayout(local_size_x = 4) in;\n\
                   shared uint counts[4];\nlayout(r32ui) uniform uimage2D colorimg4;\n\
                   void main() {\n    counts[gl_LocalInvocationIndex] = 1u;\n    barrier();\n    \
                   imageStore(colorimg4, ivec2(0), uvec4(counts[1]));\n}\n";
        let pack = Pack::from_zip_bytes(
            "P.zip",
            zip(&[
                ("shaders/deferred_a.csh", csh),
                ("shaders/prelude/core.glsl", "#version 460 core\n"),
            ]),
        )
        .unwrap();
        let pp = preprocess(&pack, "deferred_a.csh", &Macros::standard());
        assert_eq!(pp.version, Some((460, Some("core".into()))));
        translate_compute(&pp).unwrap_or_else(|e| panic!("{e:?}"));
    }

    #[test]
    fn work_group_size_is_its_layout() {
        let csh = "#version 430\nlayout(local_size_x = 8, local_size_y = 4) in;\n\
                   layout(r32ui) uniform uimage2D colorimg4;\nvoid main() {\n    \
                   imageStore(colorimg4, ivec2(gl_WorkGroupSize.xy), uvec4(gl_WorkGroupSize.z));\n}\n";
        let pack = Pack::from_zip_bytes("P.zip", zip(&[("shaders/deferred_a.csh", csh)])).unwrap();
        let c = translate_compute(&preprocess(&pack, "deferred_a.csh", &Macros::standard()))
            .unwrap_or_else(|e| panic!("{e:?}"));
        let main = &c
            .module
            .functions
            .iter()
            .find(|f| f.1.name.as_deref() == Some("hz_main"))
            .unwrap()
            .1;
        assert!(
            main.expressions
                .iter()
                .any(|(_, e)| matches!(e, naga::Expression::Literal(naga::Literal::U32(8))))
        );
        // A constant expression (GLSL 4.60, 4.4) is worked out, also where naga reads it.
        assert_eq!(
            work_group_size(
                "layout(local_size_x = min(gl_MaxComputeWorkGroupSize.x, 256 * 2), local_size_y = (3 + 1) / 2) in;\n\
                 uvec3 s = gl_WorkGroupSize;"
            )
            .as_deref(),
            Ok("layout(local_size_x = 512, local_size_y = 2) in;\nuvec3 s = uvec3(512u, 2u, 1u);")
        );
        assert_eq!(
            work_group_size("layout(local_size_x = SIZE) in;\nvoid main() {}"),
            Err("`local_size_x` is not a size Sunrise can work out".into())
        );
        assert!(
            work_group_size("layout(local_size_x = 16) in;\nuvec3 s = gl_WorkGroupSize;")
                .is_ok_and(|c| c.contains("uvec3(16u, 1u, 1u)"))
        );
        // Hex and octal literals are GLSL's integers too (4.1.3): `010` is 8.
        assert_eq!(
            work_group_size(
                "layout(local_size_x = 0x10, local_size_y = 010u) in;\nuvec3 s = gl_WorkGroupSize;"
            )
            .as_deref(),
            Ok("layout(local_size_x = 16, local_size_y = 8) in;\nuvec3 s = uvec3(16u, 8u, 1u);")
        );
        // Digits octal doesn't have after a leading `0` are decimal, as before octal was read.
        assert_eq!(
            work_group_size(
                "layout(local_size_x = 08, local_size_y = 018u) in;\nuvec3 s = gl_WorkGroupSize;"
            )
            .as_deref(),
            Ok("layout(local_size_x = 8, local_size_y = 18) in;\nuvec3 s = uvec3(8u, 18u, 1u);")
        );
    }

    /// A work group size given as a constant expression (GLSL 4.60, 4.4 and 4.4.1), kept within
    /// the implementation's: the program compiles with its value.
    #[test]
    fn quad_swaps_translate() {
        let csh = "#version 460\n#extension GL_KHR_shader_subgroup_quad : enable\n\
                   layout(local_size_x = 64) in;\n\
                   layout(rgba16f) writeonly uniform image2D colorimg4;\n\
                   void main() { vec4 v = vec4(gl_LocalInvocationID.x);\n\
                   v = subgroupQuadSwapHorizontal(v) + subgroupQuadSwapVertical(v) \
                   + subgroupQuadSwapDiagonal(v);\n\
                   imageStore(colorimg4, ivec2(gl_GlobalInvocationID.xy), v); }\n";
        let pack = Pack::from_zip_bytes("P.zip", zip(&[("shaders/deferred_a.csh", csh)])).unwrap();
        let c = translate_compute(&preprocess(&pack, "deferred_a.csh", &Macros::standard()))
            .unwrap_or_else(|e| panic!("{e:?}"));
        let mut swaps = Vec::new();
        let m = &c.module;
        let functions = m.functions.iter().map(|(_, f)| f);
        for f in functions.chain([&m.entry_points[0].function]) {
            for (statement, _) in f.body.span_iter() {
                if let naga::Statement::SubgroupGather {
                    mode: naga::GatherMode::QuadSwap(direction),
                    ..
                } = statement
                {
                    swaps.push(*direction);
                }
            }
        }
        assert_eq!(
            swaps,
            [
                naga::Direction::X,
                naga::Direction::Y,
                naga::Direction::Diagonal
            ]
        );
    }

    #[test]
    fn a_work_group_size_may_be_a_constant_expression() {
        let csh = "#version 460\nlayout(local_size_x = min(gl_MaxComputeWorkGroupSize.x, 256), \
                   local_size_y = 1, local_size_z = 1) in;\n\
                   layout(r32ui) uniform uimage2D colorimg4;\n\
                   void main() { imageStore(colorimg4, ivec2(gl_GlobalInvocationID.xy), uvec4(1u)); }\n";
        let pack = Pack::from_zip_bytes("P.zip", zip(&[("shaders/deferred_a.csh", csh)])).unwrap();
        let c = translate_compute(&preprocess(&pack, "deferred_a.csh", &Macros::standard()))
            .unwrap_or_else(|e| panic!("{e:?}"));
        let entry = &c.module.entry_points[0];
        assert_eq!(entry.workgroup_size, [256, 1, 1]);
    }

    #[test]
    fn subgroup_ids_in_a_two_dimensional_work_group() {
        let csh = "#version 460\n#extension GL_KHR_shader_subgroup_basic : enable\n\
                   layout(local_size_x = 32, local_size_y = 16) in;\n\
                   layout(r32ui) uniform uimage2D colorimg4;\n\
                   void main() { imageStore(colorimg4, ivec2(gl_GlobalInvocationID.xy), \
                   uvec4(gl_SubgroupID, gl_SubgroupInvocationID, 0u, 1u)); }\n";
        let pack = Pack::from_zip_bytes("P.zip", zip(&[("shaders/deferred_a.csh", csh)])).unwrap();
        let c = translate_compute(&preprocess(&pack, "deferred_a.csh", &Macros::standard()))
            .unwrap_or_else(|e| panic!("{e:?}"));
        assert_eq!(c.module.entry_points[0].workgroup_size, [32, 16, 1]);
    }

    #[test]
    fn compute_programs_translate() {
        let csh = "#version 430\nlayout(local_size_x = 64) in;\nconst ivec3 workGroups = ivec3(2, 1, 1);\n\
                   layout(rgba16f) writeonly uniform image2D colorimg4;\nuniform sampler2D colortex4;\n\
                   uniform float frameTimeCounter;\nshared vec3 sums[64];\nvoid main() {\n    \
                   uint i = gl_LocalInvocationID.x;\n    sums[i] = texelFetch(colortex4, ivec2(i, 0), 0).rgb * frameTimeCounter;\n    \
                   barrier();\n    if (i == 0u) imageStore(colorimg4, ivec2(0), vec4(sums[0] + subgroupAdd(sums[1]), 1.0));\n}\n";
        let pack = Pack::from_zip_bytes("P.zip", zip(&[("shaders/deferred_a.csh", csh)])).unwrap();
        let c = translate_compute(&preprocess(&pack, "deferred_a.csh", &Macros::standard()))
            .unwrap_or_else(|e| panic!("{e:?}"));
        assert_eq!(c.work_groups, Some([2, 1, 1]));
        assert_eq!(c.work_groups_render, [1.0, 1.0]);
        let render = |decl: &str| {
            let csh =
                format!("#version 430\nlayout(local_size_x = 8) in;\n{decl}\nvoid main() {{}}\n");
            let pack =
                Pack::from_zip_bytes("P.zip", zip(&[("shaders/deferred_a.csh", &csh)])).unwrap();
            translate_compute(&preprocess(&pack, "deferred_a.csh", &Macros::standard()))
                .map(|c| c.work_groups_render)
                .map_err(|e| e[0].message.clone())
        };
        assert_eq!(
            render("const vec2 workGroupsRender = vec2(0.5, 0.25);"),
            Ok([0.5, 0.25])
        );
        assert_eq!(
            render("const vec3 workGroupsRender = vec3(0.5, 1.0, 1.0);"),
            Ok([0.5, 1.0])
        );
        assert!(render("const float workGroupsRender = 0.5;").is_err());
        assert_eq!(c.module.entry_points[0].workgroup_size, [64, 1, 1]);
        let i = &c.interface;
        assert_eq!(
            (i.samplers[0].binding, i.images[0].binding),
            (1, 3),
            "{:?}",
            i.images
        );
        assert_eq!(
            (i.images[0].format.as_str(), i.images[0].access.as_str()),
            ("rgba16f", "writeonly")
        );
    }

    #[test]
    fn locals_may_hide_a_sampler() {
        let fsh = "#version 120\nuniform sampler2D specular;\nstruct M { float specular; };\n\
                   float f(float x) { float specular = x * 2.0; return specular; }\n\
                   void main() { M m = M(0.5); gl_FragColor = texture2D(specular, vec2(0.5)) * f(m.specular); }\n";
        program(
            &[("composite.vsh", VSH_120), ("composite.fsh", fsh)],
            Target::Buffers,
        )
        .unwrap_or_else(|e| panic!("{e:?}"));
    }

    #[test]
    fn errors_point_at_the_pack_file_and_line() {
        let fsh =
            "#version 120\n#include \"/lib/bad.glsl\"\nvoid main() { gl_FragColor = vec4(f()); }\n";
        let bad = "// fine\nfloat f() {\n    return undefinedThing;\n}\n";
        let errors = program(
            &[
                ("composite.vsh", VSH_120),
                ("composite.fsh", fsh),
                ("lib/bad.glsl", bad),
            ],
            Target::Buffers,
        )
        .err()
        .unwrap();
        assert_eq!(
            (errors[0].file.as_str(), errors[0].line),
            ("lib/bad.glsl", 3),
            "{errors:?}"
        );
    }

    /// Swizzled scalars, GLSL 4.20's (Kappa's weather map: `noise(p).x`).
    #[test]
    fn scalar_swizzles_translate() {
        let fsh = "#version 430\nout vec4 color;\nfloat noise(vec2 p) { return fract(p.x * 3.1); }\n\
                   void main() {\n    float a = noise(gl_FragCoord.xy * 0.1).x;\n    float s = a.r * 2.0;\n    \
                   vec2 w = s.xx + noise(vec2(a)).ss;\n    color = vec4(w, a, s);\n}\n";
        let p = program(
            &[("composite.vsh", VSH_120), ("composite.fsh", fsh)],
            Target::Buffers,
        );
        assert!(p.is_ok(), "{:?}", p.err());
    }

    /// `x / 0.0` and `sqrt(-1.0)` are GL's infinity and NaN at run time; naga folds them into
    /// constants and refuses them (Mellow, Bloop). `texelFetch2D` is GL_EXT_gpu_shader4's name
    /// (Bliss).
    #[test]
    fn infinities_nans_and_old_fetches_translate() {
        let fsh = "#version 330\nuniform sampler2D noisetex;\nout vec4 color;\nvoid main() {\n    \
                   ivec2 t = ivec2(gl_FragCoord.xy);\n    \
                   color = texelFetch2D(noisetex, t, 0) + vec4(-1.0 / 0.0) + vec4(sqrt(-1.0));\n}\n";
        let p = program(
            &[("composite.vsh", VSH_120), ("composite.fsh", fsh)],
            Target::Buffers,
        );
        assert!(p.is_ok(), "{:?}", p.err());
    }

    /// A matrix varying's column written by component, and `uint` with integer literals in
    /// `max`, `min` and `clamp` (Kappa, Hysteria).
    #[test]
    fn matrix_columns_and_unsigned_overloads_translate() {
        let vsh = "#version 330 compatibility\nout mat2x2 uv;\nvoid main() {\n    \
                   uv = mat2x2(gl_MultiTexCoord0.xy, gl_MultiTexCoord1.xy);\n    \
                   uv[1].y = uv[1].y * 0.5;\n    gl_Position = ftransform();\n}\n";
        let fsh = "#version 330\nin mat2x2 uv;\nout vec4 color;\nvoid main() {\n    uint n = 3u;\n    \
                   uint s = max(n, 1);\n    s = min(s, 32) + uint(clamp(n, 0, 7));\n    \
                   color = vec4(uv[0], uv[1]) / float(s);\n}\n";
        let p = program(
            &[("composite.vsh", vsh), ("composite.fsh", fsh)],
            Target::Buffers,
        );
        assert!(p.is_ok(), "{:?}", p.err());
    }

    /// `const`s that call a built-in naga's constant evaluator lacks (`mix`, `smoothstep`...)
    /// are evaluated where the program runs: a global by our `main`, a local in place (Bliss).
    #[test]
    fn constants_naga_cannot_fold_are_evaluated_at_run_time() {
        let fsh = "#version 120\nvarying vec2 texcoord;\nconst vec3 tint = mix(vec3(0.2), vec3(1.0), 0.25);\n\
                   const float edge = smoothstep(0.0, 1.0, 0.5), mid = 0.5;\n\
                   float shade(float x) {\n    const float k = mix(0.5, 1.0, 0.3);\n    return x * k;\n}\n\
                   void main() { gl_FragColor = vec4(tint * shade(texcoord.x) * edge * mid, 1.0); }\n";
        let p = program(
            &[("composite.vsh", VSH_120), ("composite.fsh", fsh)],
            Target::Buffers,
        );
        assert!(p.is_ok(), "{:?}", p.err());
    }

    /// `const` parameters (`const in float x`, which naga's parser refuses) translate.
    #[test]
    fn const_parameters_translate() {
        let fsh = "#version 120\nvarying vec2 texcoord;\n\
                   float lift(const in float x) { return x * 2.0; }\n\
                   vec2 both(const in vec2 a, const vec2 b, out float c) { c = a.x; return a + b; }\n\
                   float twice(const in float x);\n\
                   float twice(const in float x) { return lift(x); }\n\
                   void main() { float c; vec2 v = both(texcoord, vec2(lift(0.5)), c); \
                   gl_FragColor = vec4(v, twice(c), 1.0); }\n";
        let p = program(
            &[("composite.vsh", VSH_120), ("composite.fsh", fsh)],
            Target::Buffers,
        );
        assert!(p.is_ok(), "{:?}", p.err());
    }

    /// Arrays of arrays nest as GL reads them in every spelling: naga's frontend reverses
    /// `T x[A][B]`, `T[A][B]`, struct members and parameters, so `x[2][1]` of a `float[3][2]`
    /// would index past the inner array.
    #[test]
    fn arrays_of_arrays_keep_their_order() {
        let fsh = "#version 330\nout vec4 color;\nfloat m[3][2];\nfloat[2] n[3];\n\
                   struct S { float a[4][2]; };\nfloat f(float x[3][2]) { return x[2][1]; }\n\
                   void main() {\n    float k[3][2];\n    k[2][1] = 1.0;\n    m[2][1] = f(k);\n    \
                   n[2][1] = float[3][2](float[2](1.0, 2.0), float[2](3.0, 4.0), float[2](5.0, 6.0))[2][1];\n    \
                   S s;\n    s.a[3][1] = 2.0;\n    color = vec4(m[2][1], n[2][1], s.a[3][1], 1.0);\n}\n";
        let p = program(
            &[("composite.vsh", VSH_120), ("composite.fsh", fsh)],
            Target::Buffers,
        )
        .unwrap();
        let outer = |name: &str| {
            let (_, g) = (p.fragment.global_variables.iter())
                .find(|(_, g)| g.name.as_deref() == Some(name))
                .unwrap();
            match p.fragment.types[g.ty].inner {
                naga::TypeInner::Array { size, .. } => size,
                ref t => panic!("{t:?}"),
            }
        };
        let size = |n: u32| naga::ArraySize::Constant(std::num::NonZeroU32::new(n).unwrap());
        assert_eq!(outer("m"), size(3));
        assert_eq!(outer("n"), size(3));
    }

    /// A local named like the sampler parameter it reads in its own initializer (Potato's
    /// depth-aware blur), and like a global sampler.
    #[test]
    fn locals_named_like_samplers_read_them_first() {
        let fsh = "#version 330\nuniform sampler2D colortex1;\nuniform sampler2D depthtex0;\n\
                   uniform sampler2D colortex2;\nin vec2 uv;\nout vec4 color;\n\
                   vec3 blur(sampler2D tex, sampler2D depth, vec2 c) {\n    vec3 s = vec3(0.0);\n    \
                   for (int i = 0; i < 2; i++) {\n        float depth = texture(depth, c).x;\n        \
                   s += texture(tex, c).rgb * depth;\n    }\n    return s;\n}\n\
                   void main() {\n    float colortex2 = texture(colortex2, uv).x;\n    \
                   color = vec4(blur(colortex1, depthtex0, uv) * colortex2, 1.0);\n}\n";
        let p = program(
            &[("composite.vsh", VSH_120), ("composite.fsh", fsh)],
            Target::Buffers,
        );
        assert!(p.is_ok(), "{:?}", p.err());
    }

    /// A sampler named `texture`, called with the function of the same name (Bloop).
    #[test]
    fn samplers_named_like_functions_translate() {
        let fsh = "#version 330\nuniform sampler2D texture;\nin vec2 uv;\nout vec4 color;\n\
                   void main() {\n    color = texture(texture, uv) + texture(texture, uv, -1.0);\n}\n";
        let p = program(
            &[("composite.vsh", VSH_120), ("composite.fsh", fsh)],
            Target::Buffers,
        );
        assert!(p.is_ok(), "{:?}", p.err());
    }

    /// Parameters and locals named like a bool uniform hide it (GLSL 4.60, 4.2): the uniform is
    /// only rewritten where it is the name in scope, and a prototype's parameter ends with it.
    #[test]
    fn parameters_and_locals_named_like_bool_uniforms_hide_them() {
        let fsh = "#version 330\nuniform bool hideGUI;\nout vec4 c;\n\
                   float f(in bool hideGUI) { return hideGUI ? 1.0 : 0.0; }\n\
                   float g() { bool hideGUI = gl_FragCoord.x > 0.5; return hideGUI ? 2.0 : 0.0; }\n\
                   float h(bool hideGUI);\n\
                   void main() { c = vec4(f(true), g(), h(false), hideGUI ? 1.0 : 0.0); }\n\
                   float h(bool hideGUI) { return hideGUI ? 3.0 : 0.0; }\n";
        let p = program(
            &[("composite.vsh", VSH_120), ("composite.fsh", fsh)],
            Target::Buffers,
        )
        .unwrap_or_else(|e| panic!("{e:?}"));
        let arg = |name: &str| {
            let (_, f) = (p.fragment.functions.iter())
                .find(|(_, f)| f.name.as_deref() == Some(name))
                .unwrap();
            f.arguments[0].name.clone()
        };
        assert_eq!(arg("f").as_deref(), Some("hideGUI"));
        assert_eq!(arg("h").as_deref(), Some("hideGUI"));
        assert!(p.interface.uniforms.iter().any(|u| u.name == "hideGUI"));
        // `main` reads the uniform as an int compared with zero; `f`, `g` and `h` do not.
        assert!(reads_bool_uniform(&p));
        for name in ["f", "g", "h"] {
            let (_, func) = (p.fragment.functions.iter())
                .find(|(_, f)| f.name.as_deref() == Some(name))
                .unwrap();
            let uses = func.expressions.iter().any(|(_, e)| {
                matches!(
                    e,
                    naga::Expression::Binary {
                        op: naga::BinaryOperator::NotEqual,
                        ..
                    }
                )
            });
            assert!(!uses, "{name} read the uniform instead of its own hideGUI");
        }
    }

    /// A struct member and a member access named like a bool uniform stay plain.
    #[test]
    fn members_named_like_bool_uniforms_stay_plain() {
        let fsh = "#version 330\nuniform bool hideGUI;\nout vec4 c;\n\
                   struct S { bool hideGUI; float x; };\n\
                   float f(S v) { return v.hideGUI ? 1.0 : 0.0; }\n\
                   void main() { S s = S(true, 1.0); c = vec4(f(s), hideGUI ? 1.0 : 0.0, 0.0, 1.0); }\n";
        let p = program(
            &[("composite.vsh", VSH_120), ("composite.fsh", fsh)],
            Target::Buffers,
        )
        .unwrap_or_else(|e| panic!("{e:?}"));
        assert!(reads_bool_uniform(&p));
    }

    /// Whether `hz_main` compares an int uniform with zero (a bool uniform read).
    fn reads_bool_uniform(p: &Program) -> bool {
        let (_, main) = (p.fragment.functions.iter())
            .find(|(_, f)| f.name.as_deref() == Some("hz_main"))
            .unwrap();
        main.expressions.iter().any(|(_, e)| {
            matches!(
                e,
                naga::Expression::Binary {
                    op: naga::BinaryOperator::NotEqual,
                    ..
                }
            )
        })
    }

    /// A `for` header's variable (and a second declarator) hide the uniform to the loop's end.
    #[test]
    fn for_header_and_second_declarators_hide_bool_uniforms() {
        let fsh = "#version 330\nuniform bool hideGUI;\nout vec4 c;\n\
                   void main() {\n    float t = 0.0;\n    \
                   for (bool hideGUI = false; t < 2.0; t += 1.0) { t += hideGUI ? 1.0 : 0.0; }\n    \
                   for (int i = 0, hideGUI = 3; i < 2; i++) { t += float(hideGUI); }\n    \
                   bool a = true, hideGUI = false, b = a;\n    t += hideGUI ? 1.0 : 0.0;\n    \
                   c = vec4(t, b ? 1.0 : 0.0, 0.0, 1.0);\n}\n";
        let p = program(
            &[("composite.vsh", VSH_120), ("composite.fsh", fsh)],
            Target::Buffers,
        )
        .unwrap_or_else(|e| panic!("{e:?}"));
        assert!(!reads_bool_uniform(&p), "the local hides the uniform");
        let fsh = "#version 330\nuniform bool hideGUI;\nout vec4 c;\n\
                   void main() {\n    float t = 0.0;\n    \
                   for (bool hideGUI = false; t < 2.0; t += 1.0) { t += hideGUI ? 1.0 : 0.0; }\n    \
                   for (int i = 0, k = 3; i < 2; i++) { t += float(k); }\n    \
                   c = vec4(t, hideGUI ? 1.0 : 0.0, 0.0, 1.0);\n}\n";
        let p = program(
            &[("composite.vsh", VSH_120), ("composite.fsh", fsh)],
            Target::Buffers,
        )
        .unwrap_or_else(|e| panic!("{e:?}"));
        assert!(reads_bool_uniform(&p), "the uniform is back after the loop");
    }

    /// A `for` loop with a single-statement body: its variable hides the uniform to the `;`.
    #[test]
    fn unbraced_for_body_ends_the_hiding_at_its_statement() {
        let fsh = "#version 330\nuniform bool hideGUI;\nout vec4 c;\n\
                   void main() {\n    float t = 0.0;\n    \
                   for (bool hideGUI = false; t < 2.0; t += 1.0) t += hideGUI ? 1.0 : 0.0;\n    \
                   c = vec4(t, hideGUI ? 1.0 : 0.0, 0.0, 1.0);\n}\n";
        let p = program(
            &[("composite.vsh", VSH_120), ("composite.fsh", fsh)],
            Target::Buffers,
        )
        .unwrap_or_else(|e| panic!("{e:?}"));
        assert!(reads_bool_uniform(&p));
        // The body is a `return`, which the translator rewrites on its own.
        let fsh = "#version 330\nuniform bool hideGUI;\nout vec4 c;\n\
                   float f(float t) {\n    \
                   for (bool hideGUI = false; t < 2.0; t += 1.0) return hideGUI ? 1.0 : t;\n    \
                   return hideGUI ? 1.0 : 0.0;\n}\n\
                   void main() { c = vec4(f(0.0)); }\n";
        let p = program(
            &[("composite.vsh", VSH_120), ("composite.fsh", fsh)],
            Target::Buffers,
        );
        assert!(p.is_ok(), "{:?}", p.err());
    }

    /// A sampler parameter's name reused as a local of an inner block, then read again.
    #[test]
    fn sampler_parameter_is_back_after_the_block_of_a_local() {
        let fsh = "#version 330\nuniform sampler2D colortex1;\nin vec2 uv;\nout vec4 color;\n\
                   vec4 f(sampler2D tex, vec2 c) {\n    vec4 r = vec4(0.0);\n    \
                   if (c.x > 0.5) { float tex = 2.0; r += vec4(tex); }\n    \
                   return r + texture(tex, c);\n}\n\
                   void main() { color = f(colortex1, uv); }\n";
        let p = program(
            &[("composite.vsh", VSH_120), ("composite.fsh", fsh)],
            Target::Buffers,
        );
        assert!(p.is_ok(), "{:?}", p.err());
    }

    /// A local in an inner block hides the uniform only to the block's end.
    #[test]
    fn bool_uniform_is_back_after_the_block_of_a_local() {
        let fsh = "#version 330\nuniform bool hideGUI;\nout vec4 c;\n\
                   void main() {\n    c = vec4(0.0);\n    \
                   if (gl_FragCoord.x > 0.5) { bool hideGUI = true; c.r = hideGUI ? 1.0 : 0.0; }\n    \
                   c.a = hideGUI ? 1.0 : 0.0;\n}\n";
        let p = program(
            &[("composite.vsh", VSH_120), ("composite.fsh", fsh)],
            Target::Buffers,
        );
        let p = p.unwrap_or_else(|e| panic!("{e:?}"));
        assert!(
            reads_bool_uniform(&p),
            "the uniform is back after the block"
        );
    }

    #[test]
    fn storage_buffer_extension_keeps_the_legacy_buffer_keyword() {
        let fragment = "#version 130\n#extension GL_ARB_shader_storage_buffer_object : enable\nlayout(std430,binding=0) readonly buffer Data{uvec4 cells[4];}data;void main(){gl_FragColor=vec4(data.cells[0]);}";
        let result = program(
            &[("composite.vsh", VSH_120), ("composite.fsh", fragment)],
            Target::Window,
        );
        assert!(result.is_ok(), "{:?}", result.err());
    }
    #[test]
    fn ordinary_legacy_buffer_identifiers_still_translate() {
        let fragment = "#version 120\nvoid main(){float buffer=0.5;gl_FragColor=vec4(buffer);}";
        let result = program(
            &[("composite.vsh", VSH_120), ("composite.fsh", fragment)],
            Target::Window,
        );
        assert!(result.is_ok(), "{:?}", result.err());
    }

    fn check_shipped_writers(module: &naga::Module) {
        let info = Validator::new(ValidationFlags::all(), Capabilities::all())
            .subgroup_operations(naga::valid::SubgroupOperationSet::all())
            .subgroup_stages(naga::valid::ShaderStages::all())
            .validate(module)
            .expect("module must validate");
        let entry = &module.entry_points[0];
        let stage = entry.stage;
        let point = entry.name.clone();

        let spv_opts = naga::back::spv::Options {
            lang_version: (1, 3),
            flags: naga::back::spv::WriterFlags::LABEL_VARYINGS
                | naga::back::spv::WriterFlags::FORCE_POINT_SIZE,
            ..Default::default()
        };
        let spv_pipe = naga::back::spv::PipelineOptions {
            shader_stage: stage,
            entry_point: point.clone(),
        };
        naga::back::spv::write_vec(module, &info, &spv_opts, Some(&spv_pipe))
            .expect("SPIR-V writer must accept boundary module");

        let hlsl_opts = naga::back::hlsl::Options {
            shader_model: naga::back::hlsl::ShaderModel::V6_0,
            fake_missing_bindings: true,
            ..Default::default()
        };
        let hlsl_pipe = naga::back::hlsl::PipelineOptions {
            entry_point: Some((stage, point)),
        };
        let mut hlsl_out = String::new();
        naga::back::hlsl::Writer::new(&mut hlsl_out, &hlsl_opts, &hlsl_pipe)
            .write(module, &info, None)
            .expect("HLSL writer must accept boundary module");

        let msl_opts = naga::back::msl::Options {
            lang_version: (2, 4),
            fake_missing_bindings: true,
            ..Default::default()
        };
        naga::back::msl::write_string(
            module,
            &info,
            &msl_opts,
            &naga::back::msl::PipelineOptions::default(),
        )
        .expect("MSL writer must accept boundary module");
    }

    #[test]
    fn deeply_nested_statements_are_refused_with_location_before_translation() {
        let limit = naga::front::glsl::MAX_RECURSION_DEPTH as usize;
        let do_fragment = format!(
            "#version 120\nvoid main() {{\n    {}gl_FragColor = vec4(1.0);{}\n}}\n",
            "do ".repeat(limit),
            " while (false);".repeat(limit),
        );
        let errors = program(
            &[("composite.vsh", VSH_120), ("composite.fsh", &do_fragment)],
            Target::Window,
        )
        .err()
        .expect("deeply nested do statements must be refused");
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].file, "composite.fsh");
        assert_eq!(errors[0].line, 3);
        assert_eq!(errors[0].stage, Some(ShaderStage::Fragment));
        assert!(
            errors[0].message.contains("Shader nesting exceeds"),
            "{}",
            errors[0].message
        );

        let half = limit / 2;
        let braced_fragment = format!(
            "#version 120\nvoid main() {{\n    bool c = true;\n    {}{{ {}gl_FragColor = vec4(1.0); }}\n}}\n",
            "if (c) ".repeat(half),
            "if (c) ".repeat(limit - half),
        );
        let errors = program(
            &[
                ("composite.vsh", VSH_120),
                ("composite.fsh", &braced_fragment),
            ],
            Target::Window,
        )
        .err()
        .expect("brace-less statements inside outer control braces must be refused");
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].file, "composite.fsh");
        assert_eq!(errors[0].line, 4);
        assert_eq!(errors[0].stage, Some(ShaderStage::Fragment));
        assert!(
            errors[0].message.contains("Shader nesting exceeds"),
            "{}",
            errors[0].message
        );

        let else_if_fragment = format!(
            "#version 120\nvoid main() {{\n    bool c = true;\n    if (c) {{ gl_FragColor = vec4(1.0); }}{}\n}}\n",
            " else if (c) { gl_FragColor = vec4(1.0); }".repeat(limit),
        );
        let errors = program(
            &[
                ("composite.vsh", VSH_120),
                ("composite.fsh", &else_if_fragment),
            ],
            Target::Window,
        )
        .err()
        .expect("deep else-if chain must be refused");
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].file, "composite.fsh");
        assert_eq!(errors[0].line, 4);
        assert!(
            errors[0].message.contains("Shader nesting exceeds"),
            "{}",
            errors[0].message
        );
    }

    #[test]
    fn deeply_nested_stage_is_refused_with_location_before_translation() {
        let depth = naga::front::glsl::MAX_RECURSION_DEPTH as usize;
        let fragment = format!(
            "#version 120\nvoid main() {{\n    float x = {}1.0{};\n    gl_FragColor = vec4(x);\n}}\n",
            "(".repeat(depth),
            ")".repeat(depth),
        );
        let errors = program(
            &[("composite.vsh", VSH_120), ("composite.fsh", &fragment)],
            Target::Window,
        )
        .err()
        .expect("deeply nested fragment stage must be refused");
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].file, "composite.fsh");
        assert_eq!(errors[0].line, 3);
        assert_eq!(errors[0].stage, Some(ShaderStage::Fragment));
        assert!(
            errors[0].message.contains("Shader nesting exceeds"),
            "{}",
            errors[0].message
        );
    }

    #[test]
    fn deep_left_associative_expression_chain_is_refused_with_location() {
        // Parses iteratively in `parse_binary`'s loop (`recursion_depth <= 2`), so only the
        // structural HIR expression height check catches it before recursive lowering.
        let ops = naga::front::glsl::MAX_RECURSION_DEPTH as usize + 1;
        let fragment = format!(
            "#version 120\nvoid main() {{\n    float x = 0.001;\n    float y = x{};\n    gl_FragColor = vec4(y);\n}}\n",
            " + x".repeat(ops),
        );
        let errors = program(
            &[("composite.vsh", VSH_120), ("composite.fsh", &fragment)],
            Target::Window,
        )
        .err()
        .expect("left-associative expression chain past height limit must be refused");
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].file, "composite.fsh");
        assert_eq!(errors[0].line, 4);
        assert_eq!(errors[0].stage, Some(ShaderStage::Fragment));
        assert!(
            errors[0].message.contains("Shader nesting exceeds"),
            "{}",
            errors[0].message
        );
    }

    #[test]
    fn wide_shallow_shader_passes_translation_validation_and_shipped_writers() {
        // Over 300 total operators and 300 sequential `if` blocks, all at shallow depth.
        let mut body = String::from("    float acc = 0.0;\n    float x = 0.25;\n");
        for i in 0..80 {
            writeln!(
                body,
                "    vec4 v{i} = vec4(x + 1.0, x * 2.0, x - 3.0, x / 4.0);\n    \
                 if (v{i}.x > 0.0) {{ acc += dot(v{i}, vec4(0.25)); }}"
            )
            .unwrap();
        }
        let fragment =
            format!("#version 120\nvoid main() {{\n{body}    gl_FragColor = vec4(acc);\n}}\n");
        let built = program(
            &[("composite.vsh", VSH_120), ("composite.fsh", &fragment)],
            Target::Window,
        )
        .expect("wide shallow shader must succeed");
        check_shipped_writers(&built.fragment);
    }

    #[test]
    fn stage_at_nesting_limit_translates_on_shader_pack_stack() {
        // Matches `sunrise_threads::GAME_THREAD_STACK_BYTES` (8 MiB), the smallest production
        // thread stack that runs the shader translator (main thread via `packaging/windows/exe.rs`
        // and the `"Shader pack"` worker at `gfx/shader_pack.rs:380`).
        const SHADER_PACK_STACK_BYTES: usize = 8 * 1024 * 1024;
        let handle = std::thread::Builder::new()
            .stack_size(SHADER_PACK_STACK_BYTES)
            .spawn(|| {
                let limit = naga::front::glsl::MAX_RECURSION_DEPTH as usize;
                let expected_msg = format!("Shader nesting exceeds {limit} levels");
                for delta in 0..=1 {
                    let depth = limit + delta;
                    // 1. Parentheses: 1 (`parse_statement`) + `limit - 1 + delta` (`LeftParen`)
                    //    = `limit + delta`.
                    let parens = format!(
                        "#version 120\nvoid main() {{\n    float x = {}1.0{};\n    gl_FragColor = vec4(x);\n}}\n",
                        "(".repeat(limit - 1 + delta),
                        ")".repeat(limit - 1 + delta),
                    );
                    // 2. Left-associative binary chain: HIR height 0 (leaf `x`) + `limit + delta`
                    //    (`+ x` nodes) = `limit + delta`; `parse_binary` is iterative (parser
                    //    depth stays 1).
                    let chain = format!(
                        "#version 120\nvoid main() {{\n    float x = 0.001;\n    float y = x{};\n    gl_FragColor = vec4(y);\n}}\n",
                        " + x".repeat(limit + delta),
                    );
                    // 3. Braced nested `do` statements: each `do { ... } while (false);` takes 2
                    //    levels (`do` + `{ ... }`), innermost `gl_FragColor = vec4(1.0);` takes 3
                    //    (`parse_statement` + `parse_assignment` + `parse_function_call_args`),
                    //    and `blocks` outer `{ ... }` blocks make up the remainder:
                    //    `blocks + 2 * loops + 3 = limit + delta` (1 + 2*98 + 3 = 200; +1 block
                    //    gives 201).
                    let loops = (limit - 3) / 2;
                    let blocks = depth - 2 * loops - 3;
                    let nested_do = format!(
                        "#version 120\nvoid main() {{\n    {}{}gl_FragColor = vec4(1.0);{}{}\n}}\n",
                        "{".repeat(blocks),
                        "do {".repeat(loops),
                        "} while (false);".repeat(loops),
                        "}".repeat(blocks),
                    );
                    for (case, expected_line, fragment) in [
                        ("parens", 3, &parens),
                        ("chain", 4, &chain),
                        ("braced_nested_do", 3, &nested_do),
                    ] {
                        let result = program(
                            &[("composite.vsh", VSH_120), ("composite.fsh", fragment)],
                            Target::Window,
                        );
                        if delta == 0 {
                            let built = result.unwrap_or_else(|errors| {
                                panic!(
                                    "boundary shader `{case}` at depth {depth} must translate: \
                                     {errors:?}"
                                )
                            });
                            check_shipped_writers(&built.fragment);
                        } else {
                            let Err(errors) = result else {
                                panic!(
                                    "boundary shader `{case}` at depth {depth} must be refused"
                                );
                            };
                            assert_eq!(errors.len(), 1, "{case} depth {depth}: {errors:?}");
                            assert_eq!(
                                errors[0].file, "composite.fsh",
                                "{case} depth {depth}: {errors:?}"
                            );
                            assert_eq!(
                                errors[0].line, expected_line,
                                "{case} depth {depth}: {errors:?}"
                            );
                            assert_eq!(
                                errors[0].stage,
                                Some(ShaderStage::Fragment),
                                "{case} depth {depth}: {errors:?}"
                            );
                            assert_eq!(
                                errors[0].message, expected_msg,
                                "{case} depth {depth}: {errors:?}"
                            );
                        }
                    }
                }
            })
            .unwrap();
        handle.join().unwrap();
    }

    #[test]
    fn struct_chain_at_nesting_limit_translates_on_shader_pack_stack() {
        const SHADER_PACK_STACK_BYTES: usize = 8 * 1024 * 1024;
        let handle = std::thread::Builder::new()
            .stack_size(SHADER_PACK_STACK_BYTES)
            .spawn(|| {
                let limit = naga::front::glsl::MAX_RECURSION_DEPTH as usize;
                let expected_msg = format!("Shader nesting exceeds {limit} levels");
                for delta in 0..=1 {
                    // A struct's depth is one more than its deepest member's, a type without
                    // arrays or structs has 0: `S0 { float }` is 1 and `S<k>` (holding one
                    // `S<k-1>`) is `k + 1`. `limit + delta` structs end at `S<limit + delta - 1>`,
                    // depth `limit + delta`: 200 is accepted, 201 is refused at that struct.
                    // Line 1 is `#version`, `S<k>` is on line `k + 2`.
                    let count = limit + delta;
                    let mut fragment = String::from("#version 120\n");
                    fragment.push_str("struct S0 { float a; };\n");
                    for k in 1..count {
                        writeln!(fragment, "struct S{k} {{ S{} a; }};", k - 1).unwrap();
                    }
                    fragment.push_str("void main() {\n    gl_FragColor = vec4(1.0);\n}\n");
                    let result = program(
                        &[("composite.vsh", VSH_120), ("composite.fsh", &fragment)],
                        Target::Window,
                    );
                    if delta == 0 {
                        result.unwrap_or_else(|errors| {
                            panic!("struct chain of depth {count} must translate: {errors:?}")
                        });
                    } else {
                        let Err(errors) = result else {
                            panic!("struct chain of depth {count} must be refused");
                        };
                        assert_eq!(errors.len(), 1, "{errors:?}");
                        assert_eq!(errors[0].file, "composite.fsh", "{errors:?}");
                        assert_eq!(
                            errors[0].line,
                            u32::try_from(count + 1).unwrap(),
                            "{errors:?}"
                        );
                        assert_eq!(errors[0].message, expected_msg, "{errors:?}");
                    }
                }
            })
            .unwrap();
        handle.join().unwrap();
    }

    #[test]
    fn deeply_nested_compute_stage_is_refused_with_location_before_translation() {
        let depth = naga::front::glsl::MAX_RECURSION_DEPTH as usize;
        let compute = format!(
            "#version 430\nlayout(local_size_x = 1) in;\nvoid main() {{\n    float x = {}1.0{};\n}}\n",
            "(".repeat(depth),
            ")".repeat(depth),
        );
        let pack =
            Pack::from_zip_bytes("nest.zip", zip(&[("shaders/composite.csh", &compute)])).unwrap();
        let errors = translate_compute(&preprocess(&pack, "composite.csh", &Macros::standard()))
            .err()
            .expect("deeply nested compute stage must be refused");
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].file, "composite.csh");
        assert_eq!(errors[0].line, 4);
        assert_eq!(errors[0].stage, Some(ShaderStage::Compute));
        assert!(
            errors[0].message.contains("Shader nesting exceeds"),
            "{}",
            errors[0].message
        );
    }

    #[test]
    fn compute_stage_at_nesting_limit_translates_on_shader_pack_stack() {
        const SHADER_PACK_STACK_BYTES: usize = 8 * 1024 * 1024;
        let handle = std::thread::Builder::new()
            .stack_size(SHADER_PACK_STACK_BYTES)
            .spawn(|| {
                let depth = naga::front::glsl::MAX_RECURSION_DEPTH as usize - 1;
                let compute = format!(
                    "#version 430\nlayout(local_size_x = 1) in;\nvoid main() {{\n    float x = {}1.0{};\n}}\n",
                    "(".repeat(depth),
                    ")".repeat(depth),
                );
                let pack =
                    Pack::from_zip_bytes("nest.zip", zip(&[("shaders/composite.csh", &compute)]))
                        .unwrap();
                let built =
                    translate_compute(&preprocess(&pack, "composite.csh", &Macros::standard()))
                        .expect("compute stage at limit must translate");
                check_shipped_writers(&built.module);
            })
            .unwrap();
        handle.join().unwrap();
    }

    #[test]
    fn deeply_nested_pre_naga_walkers_are_bounded() {
        let over = naga::front::glsl::MAX_RECURSION_DEPTH as usize + 1;
        // ConstantSize (work_group_size / layout qualifier constant expression).
        let mut words = vec!["("; over];
        words.push("1");
        words.extend(std::iter::repeat_n(")", over));
        assert_eq!(ConstantSize::eval(&words), None);

        // image_parameters::Rewriter::calls.
        let image_shader = format!(
            "#version 430\nlayout(rgba8) uniform image2D img;\n\
             float f(image2D i, float x) {{ return x; }}\n\
             void main() {{ float y = {}1.0{}; }}\n",
            "f(img, ".repeat(over),
            ")".repeat(over),
        );
        assert!(image_parameters::rewrite(&image_shader).is_err());

        // array_constructors::walk stops recursing at the limit and naga refuses the shader.
        let array_ctor = format!(
            "#version 430\nvoid main() {{\n    float x = {}1.0{}[0];\n    gl_FragColor = vec4(x);\n}}\n",
            "float[1](".repeat(over),
            ")".repeat(over),
        );
        let errors = program(
            &[("composite.vsh", VSH_120), ("composite.fsh", &array_ctor)],
            Target::Window,
        )
        .err()
        .expect("deeply nested array constructors must be refused");
        assert!(
            errors[0].message.contains("Shader nesting exceeds"),
            "{}",
            errors[0].message
        );
    }

    #[test]
    fn failed_deep_program_is_skipped_without_aborting_pack_load() {
        let over = naga::front::glsl::MAX_RECURSION_DEPTH as usize + 1;
        let bad_composite = format!(
            "#version 120\nvoid main() {{\n    float x = 0.001;\n    float y = x{};\n    gl_FragColor = vec4(y);\n}}\n",
            " + x".repeat(over),
        );
        let good_final = "#version 120\nvoid main() {\n    gl_FragColor = vec4(1.0);\n}\n";
        let pack = Pack::from_zip_bytes(
            "skip-deep.zip",
            zip(&[
                ("shaders/composite.vsh", VSH_120),
                ("shaders/composite.fsh", &bad_composite),
                ("shaders/final.vsh", VSH_120),
                ("shaders/final.fsh", good_final),
            ]),
        )
        .unwrap();
        let post = crate::load_post(
            &pack,
            "",
            &crate::Properties::default(),
            &Macros::standard(),
            &Default::default(),
        );
        assert!(
            !post.programs.iter().any(|p| p.name == "composite"),
            "failing composite program must be skipped"
        );
        assert!(
            post.programs.iter().any(|p| p.name == "final"),
            "sibling valid final program must still load"
        );
        assert!(
            post.notes
                .iter()
                .any(|n| n.contains("composite.fsh") && n.contains("Shader nesting exceeds")),
            "{:?}",
            post.notes
        );
    }
}

#[cfg(test)]
mod image_parameter_and_mixed_integer_bounds_tests;
