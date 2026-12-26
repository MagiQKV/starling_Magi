//! The first pass over a stage's tokens: what it declares at global scope, which of its
//! functions take samplers, which outputs and built-ins it uses.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::Write;

use naga::ShaderStage;

use super::Error;
use super::rewrite::{attribute_value, is_zero_literal};
use crate::Preprocessed;
use crate::macros::lex;
#[path = "scan/starling.rs"]
mod starling;
#[allow(unused_imports)]
pub use self::starling::*;

/// A varying: its name and its declaration with `@` where the name goes (`flat ivec2 @[2];`).
pub(super) struct Var {
    pub(super) name: String,
    pub(super) decl: String,
    /// Of a struct type: the pack's declaration stays as a private global, and the members
    /// travel in varyings of ours (`struct_parts`).
    pub(super) structure: bool,
    /// The token of its type, where an error about it points.
    pub(super) at: usize,
}

/// `layout(rgba16f) uniform writeonly image2D colorimg4;`
#[derive(Clone)]
pub(super) struct ImageDecl {
    pub(super) name: String,
    pub(super) ty: String,
    pub(super) format: String,
    /// `readonly`, `writeonly` or empty (both).
    pub(super) access: String,
    /// Declared `coherent` or `volatile`: invocations of a dispatch share it as it changes.
    pub(super) coherent: bool,
}

pub(super) struct Stage<'p> {
    pub(super) kind: ShaderStage,
    pub(super) pp: &'p Preprocessed,
    pub(super) tokens: Vec<&'p str>,
    /// Token ranges to blank out (declarations moved into the header).
    pub(super) removed: Vec<std::ops::Range<usize>>,
    /// Name, type with its array suffix, token of the type.
    pub(super) uniforms: Vec<(String, String, usize)>,
    pub(super) samplers: Vec<(String, String)>,
    /// Uniform names with constant initializers retained as compiler constants.
    pub(super) defaults: Vec<(String, usize)>,
    pub(super) images: Vec<ImageDecl>,
    /// The bindings of the SSBOs (`buffer` blocks), in set 4.
    pub(super) buffers: BTreeSet<u32>,
    pub(super) ins: Vec<Var>,
    pub(super) outs: Vec<Var>,
    /// Vertex inputs, now private globals, and the value our `main` gives each.
    /// Vertex inputs: name, our composite value, type.
    pub(super) attributes: Vec<(String, String, String)>,
    /// A gbuffers-style program: the matrices are the frame's, not the quad's.
    pub(super) gbuffers: bool,
    /// `normals` and `specular` are paged maps (`GbuffersInputs::paged_maps`).
    pub(super) paged_maps: bool,
    /// The pack's fragment outputs, declared again with their locations.
    pub(super) frag_outs: Vec<(u32, String)>,
    /// Narrow outputs copied into their vec4 after the pack's `main`.
    pub(super) out_copies: Vec<String>,
    /// The pack's own fragment outputs declared as they are (not widened): at each location,
    /// what our `main` names it by (`c`, `c[0]` for an array) and its type.
    pub(super) named_outs: BTreeMap<u32, (String, String)>,
    /// Locations whose `hz_outN` is ours, filled from the pack's outputs: its vector type and
    /// the components written so far (a bit each).
    pub(super) wide_outs: HashMap<u32, (&'static str, u8)>,
    /// The stage calls `inverse`, which ours replaces, and doesn't define its own.
    pub(super) inverse: bool,
    /// The stage calls `textureGatherOffsets`, which naga lacks: ours is in the prelude.
    pub(super) gather_offsets: bool,
    /// The stage calls `textureQueryLod`, which naga lacks: ours is in the prelude.
    pub(super) query_lod: bool,
    /// The stage calls `dot` / `normalize` and defines neither: the scalar overloads GLSL has
    /// (`dot(float, float)`, `normalize(float)`) and naga lacks go in the prelude.
    pub(super) scalar_dot: bool,
    pub(super) scalar_normalize: bool,
    /// `min3`, `max3` and `mid3` the stage calls with GL_AMD_shader_trinary_minmax enabled and
    /// doesn't define itself: naga lacks them, so ours are in the prelude.
    pub(super) trinary: Vec<&'p str>,
    /// The pack's functions that take samplers: which parameters are samplers.
    pub(super) sampler_functions: HashMap<String, Vec<bool>>,
    /// The pack's structs: each member's type and name with its array suffix.
    pub(super) structs: HashMap<String, Vec<(String, String)>>,
    /// `out struct S { .. } s;` or `struct S { .. } s;`: the qualifiers and `S`, read with the
    /// declarators after `}`.
    struct_qualifiers: Vec<usize>,
    pub(super) outputs: BTreeSet<u32>,
    pub(super) frag_coord: bool,
    /// Tokens written differently, by index.
    pub(super) replaced: HashMap<usize, String>,
    /// Globals whose initializer runs in our `main` (`g = hz_init_g();`), in order.
    pub(super) inits: Vec<String>,
    /// Globals without an initializer or `const` (`T g;`): the `;` that ends each one's
    /// declaration, its name and its type, for a stage run again to set it back to its first
    /// value (`hz_zero_g`, a global of ours declared after it and never written).
    pub(super) uninitialized: Vec<(usize, String, String)>,
    /// Authored global names; automatic core matrix inputs must not hide them.
    pub(super) globals: BTreeSet<String>,
    /// The other names the stage declares at file scope: its structs' and blocks' names, a
    /// block's instances, and the members of a block without one, which the stage reads as
    /// globals (GLSL 4.60, 4.3.9). A game input of one of these names isn't given.
    pub(super) declared: BTreeSet<String>,
    /// Their captured array size constants and declarator ends: `.length()` stays type-only.
    pub(super) runtime_array_lengths: HashMap<String, (String, usize)>,
    pub(super) errors: Vec<Error>,
}

/// The format qualifiers of images (GLSL 4.60, 4.4.6.2).
const IMAGE_FORMATS: [&str; 39] = [
    "rgba32f",
    "rgba16f",
    "rg32f",
    "rg16f",
    "r11f_g11f_b10f",
    "r32f",
    "r16f",
    "rgba16",
    "rgb10_a2",
    "rgba8",
    "rg16",
    "rg8",
    "r16",
    "r8",
    "rgba16_snorm",
    "rgba8_snorm",
    "rg16_snorm",
    "rg8_snorm",
    "r16_snorm",
    "r8_snorm",
    "rgba32i",
    "rgba16i",
    "rgba8i",
    "rg32i",
    "rg16i",
    "rg8i",
    "r32i",
    "r16i",
    "r8i",
    "rgba32ui",
    "rgba16ui",
    "rgb10_a2ui",
    "rgba8ui",
    "rg32ui",
    "rg16ui",
    "rg8ui",
    "r32ui",
    "r16ui",
    "r8ui",
];

pub(super) const STORAGE: [&str; 5] = ["uniform", "in", "out", "attribute", "varying"];
pub(super) const MEMORY_QUALIFIERS: [&str; 5] =
    ["readonly", "writeonly", "coherent", "volatile", "restrict"];
pub(super) const QUALIFIERS: [&str; 11] = [
    "flat",
    "smooth",
    "noperspective",
    "centroid",
    "invariant",
    "highp",
    "mediump",
    "lowp",
    "precise",
    "sample",
    "const",
];

/// Steps past a declaration's leading qualifiers (`layout(...)`, storage including `buffer`,
/// memory, interpolation, precision and `const`), stopping at the first non-qualifier token
/// (type, block name, `{`, `;`, or end). Never enters a block body or parameter list.
/// Returns `(storage, next)`.
pub(super) fn declaration_prefix(words: &[&str]) -> (Option<&'static str>, usize) {
    let mut storage = None;
    let mut k = 0;
    while let Some(&w) = words.get(k) {
        if w == "layout" {
            let mut j = k + 1;
            if words.get(j) == Some(&"(") {
                let mut depth = 0usize;
                while let Some(&t) = words.get(j) {
                    j += 1;
                    match t {
                        "(" => depth += 1,
                        ")" => {
                            depth -= 1;
                            if depth == 0 {
                                break;
                            }
                        }
                        _ => {}
                    }
                }
            }
            k = j;
            continue;
        }
        if let Some(&s) = STORAGE.iter().find(|&&s| s == w) {
            storage = Some(s);
        } else if w == "buffer" {
            storage = Some("buffer");
        } else if !QUALIFIERS.contains(&w) && !MEMORY_QUALIFIERS.contains(&w) {
            break;
        }
        k += 1;
    }
    (storage, k)
}
/// The compatibility profile's uniform state (with its `Inverse`/`Transpose` forms).
pub(super) const UNIFORM_STATE: [&str; 5] = [
    "gl_ModelViewMatrix",
    "gl_ProjectionMatrix",
    "gl_ModelViewProjectionMatrix",
    "gl_NormalMatrix",
    "gl_TextureMatrix",
];
/// The compatibility profile's vertex inputs.
pub(super) const VERTEX_INPUTS: [&str; 6] = [
    "gl_Vertex",
    "gl_Color",
    "gl_SecondaryColor",
    "gl_Normal",
    "gl_FogCoord",
    "gl_MultiTexCoord",
];
/// Built-in functions naga's constant evaluator lacks: a `const` that calls one is evaluated
/// where the program runs instead (GL drivers fold them; naga fails the program).
pub(super) const NOT_CONSTANT: [&str; 25] = [
    "mix",
    "smoothstep",
    "reflect",
    "refract",
    "faceforward",
    "transpose",
    "determinant",
    "inverse",
    "outerProduct",
    "matrixCompMult",
    "modf",
    "frexp",
    "ldexp",
    "packUnorm2x16",
    "packSnorm2x16",
    "packUnorm4x8",
    "packSnorm4x8",
    "packHalf2x16",
    "unpackUnorm2x16",
    "unpackSnorm2x16",
    "unpackUnorm4x8",
    "unpackSnorm4x8",
    "unpackHalf2x16",
    "bitfieldExtract",
    "bitfieldInsert",
];
/// Words that became keywords after GLSL 1.x and that old packs use as names.
pub(super) const LATER_KEYWORDS: [&str; 17] = [
    "sample",
    "buffer",
    "shared",
    "filter",
    "input",
    "output",
    "common",
    "partition",
    "active",
    "resource",
    "patch",
    "subroutine",
    "coherent",
    "volatile",
    "restrict",
    "readonly",
    "writeonly",
];

/// Vulkan GLSL's texture and sampler types, which naga's frontend reads as types, renamed.
const VULKAN_TYPES: [(&str, &str); 9] = [
    ("sampler", "hz_kw_sampler"),
    ("samplerShadow", "hz_kw_samplerShadow"),
    ("texture1D", "hz_kw_texture1D"),
    ("texture2D", "hz_kw_texture2D"),
    ("texture3D", "hz_kw_texture3D"),
    ("textureCube", "hz_kw_textureCube"),
    ("texture2DArray", "hz_kw_texture2DArray"),
    ("texture2DMS", "hz_kw_texture2DMS"),
    ("textureCubeArray", "hz_kw_textureCubeArray"),
];

pub(super) fn significant(t: &str) -> bool {
    !t.trim().is_empty()
}

/// An error at token `at` of `tokens`, the lexed `pp.code()`: the output line is the number of line
/// breaks before it, and [`Preprocessed::error_at_line`] names where that line came from.
pub(super) fn error_at_token(
    pp: &Preprocessed,
    tokens: &[&str],
    at: usize,
    message: impl Into<String>,
) -> Error {
    let line: usize = tokens[..at.min(tokens.len())]
        .iter()
        .map(|t| t.matches('\n').count())
        .sum();
    pp.error_at_line(line, message)
}

/// A layout qualifier's value as `Stage::layout_value` reads it.
enum LayoutValue {
    Value(u32),
    /// Past `u32::MAX`, as the pack wrote it: refused where it is used, never wrapped.
    TooLarge(String),
    /// Missing, negative or not a constant Sunrise can work out: where it is used, the output
    /// takes the next free location, or component 0.
    Unread,
}

/// The note for a fragment output whose `component` (as written) doesn't fit the location's four.
fn unsupported_component(
    name: &str,
    ty: &str,
    array: &str,
    component: &dyn std::fmt::Display,
) -> String {
    format!("`{name}`: a `{ty}{array}` output at component {component} is not supported")
}

/// `word` is an integer literal of any size as `ConstantSize` reads one: `0x` and hexadecimal
/// digits, or decimal digits (an octal literal, or one with a leading `0` that `ConstantSize`
/// reads as decimal), with an optional `u`.
fn is_integer_literal(word: &str) -> bool {
    let digits = word.strip_suffix(['u', 'U']).unwrap_or(word);
    match digits.strip_prefix("0x").or(digits.strip_prefix("0X")) {
        Some(hex) => !hex.is_empty() && hex.chars().all(|c| c.is_ascii_hexdigit()),
        None => !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit()),
    }
}

/// A fragment output narrower than four components: the vec4 of its kind, and the components
/// that fill it (alpha 1).
fn widened(ty: &str) -> Option<(&'static str, &'static str)> {
    Some(match ty {
        "float" => ("vec4", ", 0.0, 0.0, 1.0"),
        "vec2" => ("vec4", ", 0.0, 1.0"),
        "vec3" => ("vec4", ", 1.0"),
        "int" => ("ivec4", ", 0, 0, 1"),
        "ivec2" => ("ivec4", ", 0, 1"),
        "ivec3" => ("ivec4", ", 1"),
        "uint" => ("uvec4", ", 0u, 0u, 1u"),
        "uvec2" => ("uvec4", ", 0u, 1u"),
        "uvec3" => ("uvec4", ", 1u"),
        _ => return None,
    })
}

/// A scalar or vector fragment output's vec4 of its kind, its width, and the value the
/// components no output writes start from (alpha 1, as `widened` fills them).
fn output_kind(ty: &str) -> Option<(&'static str, usize, &'static str)> {
    let (wide, fill) = match ty.trim_end_matches(['2', '3', '4']) {
        "float" | "vec" => ("vec4", "vec4(0.0, 0.0, 0.0, 1.0)"),
        "int" | "ivec" => ("ivec4", "ivec4(0, 0, 0, 1)"),
        "uint" | "uvec" => ("uvec4", "uvec4(0u, 0u, 0u, 1u)"),
        _ => return None,
    };
    let width = match ty.as_bytes().last() {
        Some(&n @ b'2'..=b'4') if ty.contains("vec") => (n - b'0') as usize,
        _ if ty.contains("vec") => return None,
        _ => 1,
    };
    Some((wide, width, fill))
}

/// `sampler2D`, `isampler3D`, `usampler2D`, `sampler2DShadow`...
pub(super) fn is_sampler_type(t: &str) -> bool {
    t.trim_start_matches(['i', 'u']).starts_with("sampler")
}

/// The members a struct's or a block's body declares, from its `{` at `open` (GLSL 4.60, 4.1.8
/// and 4.3.9: `[layout(...)] [qualifiers] type[...] name[...], name[...];`, no definition
/// inside): each name's token, and the body's `}` (or the end).
pub(super) fn members(tokens: &[&str], open: usize) -> (Vec<usize>, usize) {
    let next = |mut i: usize| {
        while i < tokens.len() && !significant(tokens[i]) {
            i += 1;
        }
        i
    };
    let at = |i: usize| tokens.get(i).copied().unwrap_or("}");
    // Past the bracket opened at `i` (`(` or `[`), to its match.
    let past = |i: usize| {
        let mut depth = 0;
        for (j, &t) in tokens.iter().enumerate().skip(i) {
            match t {
                "(" | "[" => depth += 1,
                ")" | "]" => {
                    depth -= 1;
                    if depth == 0 {
                        return next(j + 1);
                    }
                }
                _ => {}
            }
        }
        tokens.len()
    };
    let mut names = Vec::new();
    let mut i = next(open + 1);
    while at(i) != "}" {
        loop {
            match at(i) {
                "layout" => i = past(next(i + 1)),
                w if QUALIFIERS.contains(&w)
                    || matches!(
                        w,
                        "readonly" | "writeonly" | "coherent" | "volatile" | "restrict"
                    ) =>
                {
                    i = next(i + 1)
                }
                _ => break,
            }
        }
        // The type, and its dimensions (`float[2] a`).
        i = next(i + 1);
        while at(i) == "[" {
            i = past(i);
        }
        loop {
            if is_ident(at(i)) {
                names.push(i);
                i = next(i + 1);
            }
            while at(i) == "[" {
                i = past(i);
            }
            if at(i) != "," {
                break;
            }
            i = next(i + 1);
        }
        while !matches!(at(i), ";" | "}") {
            i += 1;
        }
        if at(i) == ";" {
            i = next(i + 1);
        }
    }
    (names, i.min(tokens.len()))
}

pub(super) fn is_ident(t: &str) -> bool {
    t.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
}

fn outer_array_length(ty: &str) -> Option<&str> {
    let open = ty.find('[')?;
    let mut depth = 0;
    for (offset, c) in ty[open..].char_indices() {
        match c {
            '[' => depth += 1,
            ']' => {
                depth -= 1;
                if depth == 0 {
                    return Some(&ty[open + 1..open + offset]);
                }
            }
            _ => {}
        }
    }
    None
}

/// Synthesized return types need the same dimension reversal as source type tokens.
fn reversed_array_dimensions(ty: &str) -> String {
    let Some(open) = ty.find('[') else {
        return ty.to_owned();
    };
    let mut tail = &ty[open..];
    let mut dimensions = Vec::new();
    while !tail.is_empty() {
        let Some(length) = outer_array_length(tail).filter(|_| tail.starts_with('[')) else {
            return ty.to_owned();
        };
        let end = length.len() + 2;
        dimensions.push(&tail[..end]);
        tail = &tail[end..];
    }
    let mut result = ty[..open].to_owned();
    for dimension in dimensions.into_iter().rev() {
        result.push_str(dimension);
    }
    result
}

impl<'p> Stage<'p> {
    pub(super) fn scan(pp: &'p Preprocessed, kind: ShaderStage) -> Self {
        let mut s = Stage {
            kind,
            pp,
            tokens: lex(pp.code()),
            removed: Vec::new(),
            uniforms: Vec::new(),
            defaults: Vec::new(),
            samplers: Vec::new(),
            images: Vec::new(),
            buffers: BTreeSet::new(),
            ins: Vec::new(),
            outs: Vec::new(),
            attributes: Vec::new(),
            frag_outs: Vec::new(),
            out_copies: Vec::new(),
            named_outs: BTreeMap::new(),
            wide_outs: HashMap::new(),
            inverse: false,
            gather_offsets: false,
            query_lod: false,
            scalar_dot: false,
            scalar_normalize: false,
            trinary: Vec::new(),
            sampler_functions: HashMap::new(),
            structs: HashMap::new(),
            struct_qualifiers: Vec::new(),
            outputs: BTreeSet::new(),
            frag_coord: false,
            gbuffers: false,
            paged_maps: false,
            replaced: HashMap::new(),
            inits: Vec::new(),
            uninitialized: Vec::new(),
            globals: BTreeSet::new(),
            declared: BTreeSet::new(),
            runtime_array_lengths: HashMap::new(),
            errors: Vec::new(),
        };
        s.rename_vulkan_types();
        let (mut start, mut depth, mut parens) = (0, 0usize, 0usize);
        let mut own_inverse = false;
        let (mut own_dot, mut own_normalize) = (false, false);
        let mut own_trinary = Vec::new();
        let trinary_enabled = pp.extensions.iter().any(|e| {
            e.split_once(':').is_some_and(|(name, behavior)| {
                name.trim() == "GL_AMD_shader_trinary_minmax" && behavior.trim() != "disable"
            })
        });
        for i in 0..s.tokens.len() {
            match s.tokens[i] {
                "(" => parens += 1,
                ")" => parens = parens.saturating_sub(1),
                "{" if depth == 0 && parens == 0 => {
                    s.global(start, i, true);
                    s.structure(start, i);
                    s.declared_with_body(start, i);
                    depth = 1;
                }
                "{" => depth += 1,
                "}" if depth > 0 => {
                    depth -= 1;
                    if depth == 0 {
                        start = i + 1;
                    }
                }
                ";" if depth == 0 && parens == 0 => {
                    s.global(start, i, false);
                    start = i + 1;
                }
                "gl_FragData" | "gl_FragColor" if kind == ShaderStage::Fragment => {
                    let n = if s.tokens[i] == "gl_FragColor" {
                        Some(0)
                    } else {
                        s.index_after(i).map(|(n, _)| n)
                    };
                    match n {
                        Some(n) => _ = s.outputs.insert(n),
                        None => s
                            .errors
                            .push(s.error(i, "`gl_FragData` needs a constant index")),
                    }
                }
                "gl_FragCoord" => s.frag_coord = true,
                "textureGatherOffsets" => s.gather_offsets = true,
                "textureQueryLod" => s.query_lod = true,
                "dot" | "normalize" => {
                    // A definition at the top level: `float dot(float a, ...)`.
                    let defines = depth == 0
                        && s.tokens[..i]
                            .iter()
                            .rfind(|t| significant(t))
                            .is_some_and(|t| is_ident(t));
                    if s.tokens[i] == "dot" {
                        s.scalar_dot = true;
                        own_dot |= defines;
                    } else {
                        s.scalar_normalize = true;
                        own_normalize |= defines;
                    }
                }
                name @ ("min3" | "max3" | "mid3") if trinary_enabled => {
                    if !s.trinary.contains(&name) {
                        s.trinary.push(name);
                    }
                    // A definition at the top level: `float max3(float a, ...)`.
                    if depth == 0
                        && s.tokens[..i]
                            .iter()
                            .rfind(|t| significant(t))
                            .is_some_and(|t| is_ident(t))
                    {
                        own_trinary.push(name);
                    }
                }
                "inverse" => {
                    s.inverse = true;
                    // `mat4 inverse(mat4 m)`: a pack for GLSL 1.20, which has none, wrote its own.
                    own_inverse |= depth == 0
                        && s.tokens[..i]
                            .iter()
                            .rfind(|t| significant(t))
                            .is_some_and(|t| is_ident(t));
                }
                "gl_TexCoord" => {
                    if let Some((n, _)) = s.index_after(i) {
                        s.builtin_varying(format!("hz_TexCoord{n}"), "vec4");
                    }
                }
                "gl_FrontColor" => s.builtin_varying("hz_FrontColor".into(), "vec4"),
                "gl_Color" if kind == ShaderStage::Fragment => {
                    s.builtin_varying("hz_FrontColor".into(), "vec4")
                }
                "gl_FogFragCoord" => s.builtin_varying("hz_FogFragCoord".into(), "float"),
                _ => {}
            }
        }
        s.inverse &= !own_inverse;
        s.scalar_dot &= !own_dot;
        s.scalar_normalize &= !own_normalize;
        s.trinary.retain(|name| !own_trinary.contains(name));
        if s.gather_offsets {
            // Its sampler is passed as a texture and a sampler, as to the pack's own functions.
            s.sampler_functions
                .entry("textureGatherOffsets".into())
                .or_insert_with(|| vec![true, false, false, false, false]);
        }
        if s.query_lod {
            s.sampler_functions
                .entry("textureQueryLod".into())
                .or_insert_with(|| vec![true, false]);
        }
        s
    }

    /// Names that desktop GLSL leaves free but Vulkan GLSL takes for its separate texture and
    /// sampler types (`sampler2D sampler`): renamed, unless called (`texture2D(...)`).
    fn rename_vulkan_types(&mut self) {
        for i in 0..self.tokens.len() {
            let Some(&(_, renamed)) = VULKAN_TYPES.iter().find(|(t, _)| *t == self.tokens[i])
            else {
                continue;
            };
            let called = self.tokens[i + 1..]
                .iter()
                .find(|t| significant(t))
                .is_some_and(|&t| t == "(");
            if !called {
                self.tokens[i] = renamed;
            }
        }
    }

    /// A built-in varying (`gl_TexCoord[n]`, `gl_FrontColor`, `gl_FogFragCoord`) of type `ty`: an
    /// output of a vertex stage, an input of a fragment stage.
    pub(super) fn builtin_varying(&mut self, name: String, ty: &str) {
        let list = if self.kind == ShaderStage::Vertex {
            &mut self.outs
        } else {
            &mut self.ins
        };
        if !list.iter().any(|v| v.name == name) {
            list.push(Var {
                name,
                decl: format!("{ty} @;"),
                structure: false,
                at: 0,
            });
        }
    }

    /// `[ n ]` right after token `i`: the number and the index of the `]`.
    pub(super) fn index_after(&self, i: usize) -> Option<(u32, usize)> {
        let mut it = (i + 1..self.tokens.len()).filter(|&j| significant(self.tokens[j]));
        let open = it.next()?;
        let n = it.next()?;
        let close = it.next()?;
        (self.tokens[open] == "[" && self.tokens[close] == "]")
            .then(|| self.tokens[n].parse().ok().map(|n| (n, close)))
            .flatten()
    }

    pub(super) fn error(&self, token: usize, message: &str) -> Error {
        error_at_token(self.pp, &self.tokens, token, message)
    }

    /// Core names share the compatibility state for geometry, including shadow transforms.
    /// Authored non-uniform globals (or uniforms of another type) keep their own meaning.
    /// `normalMatrix` is the core profile's only (ShaderDoc's `gl_NormalMatrix`, as #9136 quotes
    /// it): in a compatibility-profile stage it stays a uniform of the frame, read as zero.
    /// `textureMatrix` is `gl_TextureMatrix[0]` in the vertex stage only: our probes read the
    /// identity in Iris 1.11.7's terrain and shadow vertex stages, and zero in the terrain
    /// fragment stage (#9080). The inverses (Pixel Perfect, Round World) only when the stage
    /// declares them as uniforms. A full-screen pass reads its own transform for the ones it
    /// declares as uniforms; undeclared ones stay errors there. A compute program has none.
    pub(super) fn core_matrix(&self, name: &str) -> Option<&'static str> {
        let &(_, ty, matrix) = CORE_MATRICES.iter().find(|m| m.0 == name)?;
        let applies = match name {
            "normalMatrix" => self.core_profile(),
            "textureMatrix" => self.kind == ShaderStage::Vertex,
            _ => true,
        };
        let declared = self.uniforms.iter().any(|(n, t, _)| n == name && t == ty);
        let inverse = name.ends_with("Inverse");
        if !applies
            || self.kind == ShaderStage::Compute
            || (!self.gbuffers && !declared)
            || (!declared && (inverse || self.globals.contains(name)))
        {
            return None;
        }
        Some(matrix)
    }

    /// The stage is in the core profile: a `#version` of 150 or later that doesn't name the
    /// compatibility profile. A fit of our #9136 probe's Iris 1.11.7 pictures (`normalMatrix` set
    /// at `330 core`, `330` and `150`, zero at `330 compatibility`), not Iris's rule. Below 150 is
    /// unmeasured (Iris drew no geometry for the `140` probe) and stays as before.
    fn core_profile(&self) -> bool {
        matches!(&self.pp.version, Some((version, profile))
            if *version >= 150 && profile.as_deref() != Some("compatibility"))
    }

    /// Remember names without interpreting their values. Commas inside constructors and array
    /// suffixes do not introduce another declarator, nor do references in an initializer.
    fn global_names(&mut self, words: &[usize], mut type_at: usize) {
        while words
            .get(type_at)
            .is_some_and(|&i| self.tokens[i] == "const" || QUALIFIERS.contains(&self.tokens[i]))
        {
            type_at += 1;
        }
        let (mut depth, mut name) = (0i32, true);
        for &i in words.iter().skip(type_at + 1) {
            let token = self.tokens[i];
            if depth == 0 && name && is_ident(token) {
                self.globals.insert(token.to_owned());
                name = false;
            }
            match token {
                "(" | "[" | "{" => depth += 1,
                ")" | "]" | "}" => depth -= 1,
                "," if depth == 0 => name = true,
                _ => {}
            }
        }
    }

    /// A statement at global scope, tokens `from..to` (without its `;`, or before a `{`).
    pub(super) fn global(&mut self, from: usize, to: usize, body: bool) {
        let mut words: Vec<usize> = (from..to)
            .filter(|&i| significant(self.tokens[i]))
            .collect();
        // A struct defined with its variables: `struct S { .. } a, b;` declares `a` and `b` as
        // `S a, b;` would, after the definition, and in an interface declaration (GLSL 4.60,
        // 4.1.8) `flat out struct S { .. } s;` as `flat out S s;` would. An anonymous struct
        // has its name by now (`anonymous_structs`).
        let pending = std::mem::take(&mut self.struct_qualifiers);
        if body {
            if let Some(s) = words.iter().position(|&i| self.tokens[i] == "struct")
                && let Some(&name) = words.get(s + 1)
            {
                self.struct_qualifiers = words[..s].to_vec();
                self.struct_qualifiers.push(name);
                return;
            }
        } else {
            words.splice(0..0, pending);
        }
        // A prototype: a `(` before any `=`, and no storage qualifier.
        let paren = words
            .iter()
            .position(|&i| matches!(self.tokens[i], "(" | "="));
        let prototype = paren.is_some_and(|p| self.tokens[words[p]] == "(")
            && !words.iter().any(|&i| STORAGE.contains(&self.tokens[i]));
        if body && words.iter().any(|&i| self.tokens[i] == "buffer") {
            return self.buffer_block(&words);
        }
        if body || prototype {
            return self.function(&words);
        }
        let mut k = 0;
        let mut storage = None;
        let mut location = None;
        let mut component = None;
        // A `location` or `component` past `u32`.
        let mut too_large = None;
        let mut format = None;
        let mut access = "";
        let mut coherent = false;
        let mut interpolation = String::new();
        while let Some(&i) = words.get(k) {
            let w = self.tokens[i];
            if w == "layout" {
                // layout(location = n, ...), an image's layout(rgba16f)
                let mut j = k + 1;
                while let Some(&t) = words.get(j) {
                    j += 1;
                    match self.tokens[t] {
                        key @ ("location" | "component") => {
                            let (value, end) = self.layout_value(&words, j);
                            match value {
                                LayoutValue::Value(n) if key == "location" => location = Some(n),
                                LayoutValue::Value(n) => component = Some(n),
                                LayoutValue::TooLarge(text) => too_large = Some((key, text)),
                                LayoutValue::Unread => {}
                            }
                            j = end;
                        }
                        f if IMAGE_FORMATS.contains(&f) => format = Some(f),
                        ")" => break,
                        _ => {}
                    }
                }
                k = j;
                continue;
            }
            if STORAGE.contains(&w) {
                storage = Some(w);
            } else if matches!(w, "readonly" | "writeonly") {
                access = w;
            } else if QUALIFIERS.contains(&w) || matches!(w, "coherent" | "volatile" | "restrict") {
                coherent |= matches!(w, "coherent" | "volatile");
                if matches!(
                    w,
                    "flat" | "smooth" | "noperspective" | "centroid" | "sample"
                ) {
                    write!(interpolation, "{w} ").unwrap();
                }
            } else {
                break;
            }
            k += 1;
        }
        // `centroid` and `sample` choose where a varying is interpolated; a `flat` one is not
        // interpolated, so GLSL (4.60, 4.5) lets them stand beside it and means nothing by
        // them. naga rejects the pair: `flat` alone says all there is.
        if interpolation.split_whitespace().any(|w| w == "flat") {
            interpolation = "flat ".to_owned();
        }
        self.global_names(&words, k);
        let Some(storage) = storage else {
            return self.initializer(&words, to);
        };
        let Some(&ty_at) = words.get(k) else { return };
        let ty = self.tokens[ty_at].to_owned();
        if words[k..].iter().any(|&i| self.tokens[i] == "{") {
            return; // An interface block: left as the pack wrote it.
        }
        // Declarators: name [array] [= init], separated by commas.
        let mut declarators: Vec<(String, String)> = Vec::new();
        let mut defaults = String::new();
        let mut j = k + 1;
        while let Some(&n) = words.get(j) {
            let name = self.tokens[n].to_owned();
            let mut array = String::new();
            j += 1;
            let mut nesting = 0;
            while let Some(&t) = words.get(j) {
                match self.tokens[t] {
                    "," if nesting == 0 => break,
                    "(" | "[" => nesting += 1,
                    ")" | "]" => nesting -= 1,
                    _ => {}
                }
                if self.tokens[t] == "=" && nesting == 0 {
                    let start = j + 1;
                    j += 1;
                    let mut depth = 0;
                    while let Some(&token) = words.get(j) {
                        match self.tokens[token] {
                            "," if depth == 0 => break,
                            "(" | "[" => depth += 1,
                            ")" | "]" => depth -= 1,
                            _ => {}
                        }
                        j += 1;
                    }
                    if storage == "uniform" && !is_sampler_type(&ty) && !ty.contains("image") {
                        let value = words[start..j]
                            .iter()
                            .map(|&i| self.tokens[i])
                            .collect::<Vec<_>>()
                            .join(" ");
                        write!(defaults, "const {ty} hz_default_{name}{array} = {value}; ")
                            .unwrap();
                        self.defaults.push((name.clone(), n));
                    }
                    break;
                }
                array.push_str(self.tokens[t]);
                j += 1;
            }
            j += 1;
            declarators.push((name, array));
        }
        let fragment = self.kind == ShaderStage::Fragment;
        let input = matches!(storage, "in" | "attribute") || (storage == "varying" && fragment);
        self.removed.push(from..to + 1);
        if !defaults.is_empty() {
            self.replaced.insert(words[0], defaults);
        }
        for (name, array) in declarators {
            let decl = format!("{interpolation}{ty} @{array};");
            match storage {
                "uniform" if is_sampler_type(&ty) => self.samplers.push((name, ty.clone())),
                "uniform" if ty.contains("image") => match format {
                    Some(format) => self.images.push(ImageDecl {
                        name,
                        ty: ty.clone(),
                        format: format.to_owned(),
                        access: access.to_owned(),
                        coherent,
                    }),
                    None => self
                        .errors
                        .push(self.error(ty_at, &format!("`{name}`: an image needs a format"))),
                },
                "uniform" => self.uniforms.push((name, format!("{ty}{array}"), ty_at)),
                _ if input && !fragment => {
                    let value = attribute_value(&name, &ty);
                    self.attributes.push((name, value, ty.clone()));
                    self.removed.pop();
                    // A private global of ours now: `in`/`attribute` and qualifiers go.
                    for &w in &words[..k] {
                        self.removed.push(w..w + 1);
                    }
                }
                _ if self.structs.contains_key(&ty) => {
                    self.removed.pop();
                    for &w in &words[..k] {
                        self.removed.push(w..w + 1);
                    }
                    let var = Var {
                        name,
                        decl,
                        structure: true,
                        at: ty_at,
                    };
                    if input {
                        self.ins.push(var);
                    } else {
                        self.outs.push(var);
                    }
                }
                _ if input => self.ins.push(Var {
                    name,
                    decl,
                    structure: false,
                    at: ty_at,
                }),
                _ if fragment => {
                    // A location or component past `u32` can't be the output's: refused, not
                    // wrapped to another.
                    if let Some((key, text)) = &too_large {
                        let message = if *key == "component" {
                            unsupported_component(&name, &ty, &array, text)
                        } else {
                            format!("`{name}`: its `location` {text} is past 4294967295")
                        };
                        self.errors.push(self.error(ty_at, &message));
                        continue;
                    }
                    let n = location.unwrap_or(self.outputs.len() as u32);
                    // Ours declares it again with the location as a decimal literal, an `int`
                    // (GLSL 4.60, 4.1.3): one past `i32::MAX` is refused here, at the pack's line.
                    if i32::try_from(n).is_err() {
                        let message = format!("`{name}`: its `location` {n} is past 2147483647");
                        self.errors.push(self.error(ty_at, &message));
                        continue;
                    }
                    let component = component.unwrap_or(0);
                    let shared = self.wide_outs.contains_key(&n);
                    if component > 0 || shared {
                        self.output_part(n, component, &ty, &name, &array, ty_at);
                        continue;
                    }
                    self.outputs.insert(n);
                    // wgpu wants every component of the target's format written; GL fills
                    // what a narrower output leaves out. Ours is a vec4, theirs a private global.
                    match widened(&ty).filter(|_| array.is_empty()) {
                        Some((wide, fill)) => {
                            self.frag_outs.push((
                                n,
                                format!(
                                    "layout(location = {n}) out {wide} hz_out{n}; {ty} {name};"
                                ),
                            ));
                            self.out_copies
                                .push(format!("hz_out{n} = {wide}({name}{fill});"));
                            let width = output_kind(&ty).map_or(4, |(_, width, _)| width);
                            self.wide_outs.insert(n, (wide, (1 << width) - 1));
                        }
                        None => {
                            let element = if array.is_empty() { "" } else { "[0]" };
                            self.named_outs
                                .insert(n, (format!("{name}{element}"), ty.clone()));
                            self.frag_outs.push((
                                n,
                                format!("layout(location = {n}) out {ty} {name}{array};"),
                            ));
                        }
                    }
                }
                _ => self.outs.push(Var {
                    name,
                    decl,
                    structure: false,
                    at: ty_at,
                }),
            }
        }
    }

    /// What our `main` names output `n` by when it holds a colour, a `vec4` of floats:
    /// `gl_FragColor`'s and `gl_FragData[n]`'s `hz_outN`, a widened or assembled float output's
    /// `hz_outN`, or the pack's own `vec4` (its first element for an array). Nothing when no
    /// output is at `n`, or it holds integers.
    pub(super) fn color_output(&self, n: u32) -> Option<String> {
        if !self.outputs.contains(&n) {
            return None;
        }
        if let Some((wide, _)) = self.wide_outs.get(&n) {
            return (*wide == "vec4").then(|| format!("hz_out{n}"));
        }
        match self.named_outs.get(&n) {
            Some((name, ty)) => (ty == "vec4").then(|| name.clone()),
            None => Some(format!("hz_out{n}")),
        }
    }

    /// A fragment output with a `component` offset, or one sharing its location with another
    /// (GLSL 4.60, 4.4.2): it fills components `component..` of the location's vector. Ours is
    /// that vector, the pack's a private global copied into its components after `main`.
    fn output_part(
        &mut self,
        n: u32,
        component: u32,
        ty: &str,
        name: &str,
        array: &str,
        ty_at: usize,
    ) {
        let kind = output_kind(ty).filter(|_| array.is_empty());
        // The components it fills, `start..end`, within the location's four.
        let fits = |width: usize| {
            let start = usize::try_from(component).ok()?;
            start
                .checked_add(width)
                .filter(|&end| end <= 4)
                .map(|end| (start, end))
        };
        let Some(((wide, width, fill), (start, end))) =
            kind.and_then(|kind| Some((kind, fits(kind.1)?)))
        else {
            let message = unsupported_component(name, ty, array, &component);
            return self.errors.push(self.error(ty_at, &message));
        };
        let mask = ((1u8 << width) - 1) << start;
        match self.wide_outs.get_mut(&n) {
            Some((other, _)) if *other != wide => {
                let message =
                    format!("`{name}`: a `{ty}` output beside a `{other}` at location {n}");
                return self.errors.push(self.error(ty_at, &message));
            }
            Some((_, written)) if *written & mask != 0 => {
                let message = format!("`{name}`: components of location {n} written twice");
                return self.errors.push(self.error(ty_at, &message));
            }
            Some((_, written)) => {
                *written |= mask;
                self.frag_outs.push((n, format!("{ty} {name};")));
            }
            None => {
                self.wide_outs.insert(n, (wide, mask));
                self.outputs.insert(n);
                self.frag_outs.push((
                    n,
                    format!("layout(location = {n}) out {wide} hz_out{n}; {ty} {name};"),
                ));
                self.out_copies.push(format!("hz_out{n} = {fill};"));
            }
        }
        let swizzle = &"xyzw"[start..end];
        self.out_copies
            .push(format!("hz_out{n}.{swizzle} = {name};"));
    }

    /// The value of the layout qualifier whose `=` is `words[at]` (`location = 1u`,
    /// `component = 1 + 1`), read as GLSL's integer constant expressions are (4.4), and the index
    /// of the `,` or `)` that ends it.
    fn layout_value(&self, words: &[usize], at: usize) -> (LayoutValue, usize) {
        if words.get(at).is_none_or(|&i| self.tokens[i] != "=") {
            return (LayoutValue::Unread, at);
        }
        let mut depth = 0usize;
        let mut end = at + 1;
        while let Some(&i) = words.get(end) {
            match self.tokens[i] {
                "(" => depth += 1,
                ")" if depth > 0 => depth -= 1,
                "," | ")" if depth == 0 => break,
                _ => {}
            }
            end += 1;
        }
        let value: Vec<&str> = words[at + 1..end].iter().map(|&i| self.tokens[i]).collect();
        let too_large = || LayoutValue::TooLarge(value.join(" "));
        let value = match super::ConstantSize::value(&value) {
            Some(v) => match u32::try_from(v) {
                Ok(v) => LayoutValue::Value(v),
                Err(_) if v > 0 => too_large(),
                Err(_) => LayoutValue::Unread,
            },
            // A lone integer literal too large for the evaluator (`18446744073709551615`).
            None if matches!(value[..], [word] if is_integer_literal(word)) => too_large(),
            None => LayoutValue::Unread,
        };
        (value, end)
    }

    /// A global `T name = a ? b : c;` or, without `const`, any initialized global: naga only
    /// evaluates constant initializers at global scope (a conditional is not one; GL drivers
    /// also take uniforms and other globals there), so each initializer becomes a function of
    /// ours on the same line (`T a; T hz_init_a() { return T(...); } T b; ...`), called by our
    /// `main` before the pack's, in file order. The return converts as GLSL's initialization
    /// does (`vec2 v = ivec2(...)`). A declarator without one beside them (`T a, b = 1.0;`) is
    /// recorded as `uninitialized` records `T a;`, with the same type. Types and sizes are
    /// written as the rewrite writes their words (`written_words`).
    pub(super) fn initializer(&mut self, words: &[usize], to: usize) {
        let text = |i: usize| self.tokens[i];
        let Some(eq) = words.iter().position(|&i| text(i) == "=") else {
            return self.uninitialized(words, to);
        };
        // Declarators, split at top-level commas: (first word, `=` if any, end).
        let mut declarators = Vec::new();
        let (mut begin, mut nesting, mut assign) = (0, 0i32, None);
        for (n, &i) in words.iter().enumerate() {
            match text(i) {
                "(" | "[" | "{" => nesting += 1,
                ")" | "]" | "}" => nesting -= 1,
                "=" if nesting == 0 && assign.is_none() => assign = Some(n),
                "," if nesting == 0 => {
                    declarators.push((begin, assign.take(), n));
                    begin = n + 1;
                }
                _ => {}
            }
        }
        declarators.push((begin, assign, words.len()));
        let constant = words[..eq].iter().any(|&i| text(i) == "const");
        // The first declarator's name ends the type.
        let first_end = declarators[0].1.unwrap_or(declarators[0].2);
        let mut brackets = 0usize;
        let Some(name_at) = words[..first_end].iter().rposition(|&i| match text(i) {
            "]" => {
                brackets += 1;
                false
            }
            "[" => {
                brackets = brackets.saturating_sub(1);
                false
            }
            t => brackets == 0 && is_ident(t),
        }) else {
            return;
        };
        // The zero-division rewrite reads hz_zero, so even a literal-only expression must run
        // at invocation time. Its value is unspecified in GLSL; keep the existing arithmetic
        // policy rather than inventing a finite replacement. Later dependent constants must
        // run after it, while unrelated constants (including comma declarators) stay constant.
        let mut runtime_names: BTreeSet<&str> = self.inits.iter().map(String::as_str).collect();
        let runtime: Vec<bool> = declarators
            .iter()
            .enumerate()
            .map(|(n, &(begin, assign, end))| {
                let run = assign.is_some_and(|a| {
                    !constant
                        || (a + 1..end).any(|n| {
                            let t = text(words[n]);
                            let next = words.get(n + 1).map(|&i| text(i));
                            t == "?"
                                || (NOT_CONSTANT.contains(&t) && next == Some("("))
                                || (t == "/" && next.is_some_and(is_zero_literal))
                                || (runtime_names.contains(t)
                                    && text(words[n - 1]) != "."
                                    && next != Some("(")
                                    // A sized array's length depends on its type, not its values.
                                    && ![".", "length", "(", ")"].iter().enumerate().all(
                                        |(offset, &t)| {
                                            words.get(n + offset + 1).is_some_and(|&i| text(i) == t)
                                        },
                                    ))
                        })
                });
                if run {
                    runtime_names.insert(text(words[if n == 0 { name_at } else { begin }]));
                }
                run
            })
            .collect();
        if !runtime.iter().any(|&run| run) {
            return;
        }
        // The type, with a `vec3[]`'s count written in.
        let mut ty = String::new();
        for &i in &words[..name_at] {
            match text(i) {
                "const" => {}
                "]" if ty.ends_with('[') => match self.array_length(i) {
                    Some(n) => write!(ty, "{n}]").unwrap(),
                    None => return,
                },
                // `T[6]`: the size and its `]` belong to the type.
                t if ty.is_empty() || t == "[" || ty.contains('[') && !ty.ends_with(']') => {
                    ty.push_str(t)
                }
                // Qualifiers before the type (`highp`...): the type is the last word.
                t => ty = t.to_owned(),
            }
        }
        if ty.is_empty() {
            return;
        }
        let ty = self.written_words(&ty);
        let mut replaced = Vec::new();
        let mut names = Vec::new();
        let mut zeros = Vec::new();
        for (n, &(begin, assign, end)) in declarators.iter().enumerate() {
            let name_at = if n == 0 { name_at } else { begin };
            let name = text(words[name_at]).to_owned();
            if !is_ident(&name) {
                return;
            }
            let stop = assign.unwrap_or(end);
            let mut array: String = words[name_at + 1..stop].iter().map(|&i| text(i)).collect();
            if array == "[]" {
                // `T x[] = T[](a, b)`: the count is written in, as the rewrite does for the name.
                match assign.and_then(|a| self.array_length(words[a - 1])) {
                    Some(n) => array = format!("[{n}]"),
                    None => return,
                }
            }
            let array = self.written_words(&array);
            let declared = format!(
                "{}{}",
                reversed_array_dimensions(&ty),
                reversed_array_dimensions(&array),
            );
            let next = if n + 1 < declarators.len() {
                let qualifier = if constant && !runtime[n + 1] {
                    "const "
                } else {
                    ""
                };
                format!(" {qualifier}{ty}")
            } else {
                String::new()
            };
            let end_token = words.get(end).copied().unwrap_or(to);
            // `T a, b = 1.0;`: `a` is set back as `T a;` is (`uninitialized`).
            if assign.is_none() {
                zeros.push((to, name.clone(), declared.clone()));
            }
            match assign {
                Some(a) if runtime[n] => {
                    let dimensions = if array.is_empty() { &ty } else { &array };
                    let capture = if let Some(length) = outer_array_length(dimensions) {
                        // Bind the size in declaration scope: a use site's local `count` must
                        // not change the length of a global declared with `[count]`.
                        let mut bound = format!("hz_array_length_{name}");
                        while self.tokens.contains(&bound.as_str())
                            || self
                                .runtime_array_lengths
                                .values()
                                .any(|(n, _)| n == &bound)
                        {
                            bound.push('_');
                        }
                        self.runtime_array_lengths
                            .insert(name.clone(), (bound.clone(), end_token));
                        format!(" const int {bound} = int({length});")
                    } else {
                        String::new()
                    };
                    // Scalars, vectors and matrices convert; arrays and structs must match.
                    let scalar = array.is_empty()
                        && !ty.contains('[')
                        && (matches!(ty.as_str(), "float" | "int" | "uint" | "bool")
                            || ty.contains("vec")
                            || ty.starts_with("mat"));
                    let (open, close) = if scalar {
                        (format!("{ty}("), ")")
                    } else {
                        (String::new(), "")
                    };
                    replaced.push((
                        words[a],
                        format!(";{capture} {declared} hz_init_{name}() {{ return {open}"),
                    ));
                    replaced.push((end_token, format!("{close}; }}{next}")));
                    names.push(name);
                }
                _ if n + 1 < declarators.len() => replaced.push((end_token, format!(";{next}"))),
                _ => {}
            }
        }
        for &i in &words[..name_at] {
            if runtime[0] && text(i) == "const" {
                self.removed.push(i..i + 1);
            }
        }
        self.replaced.extend(replaced);
        self.inits.extend(names);
        self.uninitialized.extend(zeros);
    }

    /// A global `T a, b[2];` with neither storage nor an initializer (`uninitialized`): its
    /// declarators, with the type written as `hz_init_*` returns it. Not `precision`'s
    /// statement; `invariant gl_Position;` has no declarator after its "type".
    fn uninitialized(&mut self, words: &[usize], to: usize) {
        let text = |i: usize| self.tokens[i];
        let mut k = 0;
        while words.get(k).is_some_and(|&i| QUALIFIERS.contains(&text(i))) {
            k += 1;
        }
        let Some(&ty_at) = words.get(k) else { return };
        if text(ty_at) == "precision" {
            return;
        }
        // `T[2] a`: the dimensions after the type are the type's.
        let mut ty = text(ty_at).to_owned();
        let mut j = k + 1;
        while words.get(j).is_some_and(|&i| text(i) == "[") {
            while let Some(&i) = words.get(j) {
                ty.push_str(text(i));
                j += 1;
                if text(i) == "]" {
                    break;
                }
            }
        }
        // No `(` here: a global statement with one before any `=` is a prototype (`global`).
        for declarator in words[j..].split(|&i| text(i) == ",") {
            let Some((&name, array)) = declarator.split_first() else {
                continue;
            };
            let array: String = array.iter().map(|&i| text(i)).collect();
            let ty = format!(
                "{}{}",
                reversed_array_dimensions(&ty),
                reversed_array_dimensions(&array)
            );
            self.uninitialized
                .push((to, text(name).to_owned(), self.written_words(&ty)));
        }
    }

    /// `layout(std430, binding = n) buffer Name {`: an SSBO, in set 4 at its binding. Its
    /// access qualifiers go, so that every stage binds it alike (read and write).
    ///
    /// A `set` in its layout is refused with an error naming the block: packs are GLSL written
    /// for OpenGL (spec rev 1, line 810), and GLSL 4.60.8, 4.4.5 makes `set` a compile-time
    /// error when not targeting an API that supports descriptor sets (asked in
    /// `docs/cleanroom/questions/Q-002.md`).
    fn buffer_block(&mut self, words: &[usize]) {
        let mut binding = None;
        // The depth of the parentheses of a `layout(..)` group the word is in, 0 outside one.
        let mut layout = 0usize;
        let mut set = None;
        for (k, &i) in words.iter().enumerate() {
            match self.tokens[i] {
                "(" if layout > 0
                    || k.checked_sub(1)
                        .is_some_and(|p| self.tokens[words[p]] == "layout") =>
                {
                    layout += 1
                }
                ")" if layout > 0 => layout -= 1,
                "set" if layout > 0 => _ = set.get_or_insert(i),
                _ => {}
            }
            match self.tokens[i] {
                // An extension adds real buffer syntax even in a GLSL 1.x stage.
                // It must not take the legacy identifier rename for `buffer`.
                "buffer" => {
                    self.replaced.insert(i, "buffer".into());
                }
                "binding" => {
                    binding = words
                        .get(k + 2)
                        .and_then(|&n| self.tokens[n].parse::<u32>().ok());
                    self.replaced.insert(i, "set = 4, binding".into());
                }
                "readonly" | "writeonly" | "restrict" | "coherent" | "volatile" => {
                    self.removed.push(i..i + 1)
                }
                _ => {}
            }
        }
        if let Some(at) = set {
            let name = (words.iter())
                .skip_while(|&&i| self.tokens[i] != "buffer")
                .nth(1)
                .map_or("", |&i| self.tokens[i]);
            let message = format!(
                "buffer block `{name}` names a descriptor `set` in its layout, which GLSL 4.60 \
                 (4.4.5) allows only when targeting Vulkan; shader packs target OpenGL"
            );
            self.errors.push(self.error(at, &message));
        }
        match binding {
            Some(b) => _ = self.buffers.insert(b),
            None => {
                let at = words.first().copied().unwrap_or(0);
                self.errors
                    .push(self.error(at, "a buffer block needs a binding"));
            }
        }
    }

    /// `struct Name {` at token `open`, whose words start at `from`: its members, to `}`.
    fn structure(&mut self, from: usize, open: usize) {
        let words: Vec<&str> = self.tokens[from..open]
            .iter()
            .copied()
            .filter(|t| significant(t))
            .collect();
        let [.., "struct", name] = words[..] else {
            return;
        };
        let mut members = Vec::new();
        let mut decl: Vec<&str> = Vec::new();
        for &t in &self.tokens[open + 1..] {
            match t {
                "}" => break,
                ";" => {
                    // `T a, b[2]`, after any precision or other qualifier.
                    let words: Vec<&str> =
                        decl.drain(..).filter(|w| !QUALIFIERS.contains(w)).collect();
                    let Some((ty, rest)) = words.split_first() else {
                        continue;
                    };
                    for d in rest.split(|w| *w == ",") {
                        if let Some((n, array)) = d.split_first() {
                            members.push((ty.to_string(), format!("{n}{}", array.concat())));
                        }
                    }
                }
                t if significant(t) => decl.push(t),
                _ => {}
            }
        }
        self.structs.insert(name.to_owned(), members);
    }

    /// `struct S {`, or a block (`uniform B {`, `buffer B {`, `in`/`out` `B {`), at token `open`,
    /// whose words start at `from`: the names it declares (`declared`). A block's members are
    /// the stage's globals when no instance follows its `}`.
    fn declared_with_body(&mut self, from: usize, open: usize) {
        let head: Vec<&str> = self.tokens[from..open]
            .iter()
            .copied()
            .filter(|t| significant(t))
            .collect();
        let Some(&name) = head.last().filter(|n| is_ident(n)) else {
            return; // a function, or an anonymous struct
        };
        if head.contains(&"struct") {
            self.declared.insert(name.to_owned());
            return;
        }
        if !head
            .iter()
            .any(|w| matches!(*w, "uniform" | "buffer" | "in" | "out"))
        {
            return;
        }
        self.declared.insert(name.to_owned());
        let (members, close) = members(&self.tokens, open);
        let instances: Vec<&str> = (self.tokens.get(close + 1..).unwrap_or_default())
            .iter()
            .copied()
            .filter(|t| significant(t))
            .take_while(|t| *t != ";")
            .filter(|t| is_ident(t))
            .take(1)
            .collect();
        let names = if instances.is_empty() {
            members.iter().map(|&i| self.tokens[i]).collect()
        } else {
            instances
        };
        self.declared.extend(names.into_iter().map(str::to_owned));
    }

    /// A function definition or prototype: remember which parameters are samplers.
    pub(super) fn function(&mut self, words: &[usize]) {
        let Some(open) = words.iter().position(|&i| self.tokens[i] == "(") else {
            return;
        };
        let Some(&name) = open.checked_sub(1).and_then(|n| words.get(n)) else {
            return;
        };
        self.globals.insert(self.tokens[name].to_owned());
        let mut params = Vec::new();
        let mut is_sampler = false;
        for &i in &words[open + 1..] {
            match self.tokens[i] {
                "," | ")" => {
                    params.push(is_sampler);
                    is_sampler = false;
                }
                t if is_sampler_type(t) => is_sampler = true,
                _ => {}
            }
        }
        if params.iter().any(|&p| p) {
            self.sampler_functions
                .insert(self.tokens[name].to_owned(), params);
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::translate::Target;
    use crate::translate::tests::program;

    #[test]
    fn a_struct_defined_in_a_varyings_declaration_is_a_varying() {
        // GLSL 4.60, 4.1.8: the qualifiers before `struct` apply to the declarators after `}`.
        let vsh = "#version 120\nflat varying struct P { vec2 a; vec2 b; } p, q;\nvoid main() {\n    \
                   gl_Position = ftransform();\n    p.a = vec2(1.0);\n    q.b = vec2(2.0);\n}\n";
        let fsh = "#version 120\nflat varying struct P { vec2 a; vec2 b; } p, q;\n\
                   void main() { gl_FragData[0] = vec4(p.a, q.b); }\n";
        let p = program(
            &[("composite.vsh", vsh), ("composite.fsh", fsh)],
            Target::Buffers,
        )
        .unwrap_or_else(|e| panic!("{e:?}"));
        // `p` and `q`, each packed into one slot.
        let inputs = p.fragment.entry_points[0].function.arguments.len();
        assert_eq!(inputs, 2, "{inputs} inputs");
    }
}
