//! Shader packs: the `shaderpacks/*.zip` format, written from Sunrise's clean-room specification
//! (`shader-packs-spec.md`, revision 1). This crate reads the format and knows nothing of wgpu;
//! the game's renderer runs what it produces.
//!
//! - [`Pack`]: a pack as a folder or a zip, with paths relative to its `shaders` folder (spec 1.1).
//! - [`discover`]: the packs in a `shaderpacks` folder.
//! - [`Properties`]: `shaders.properties` and the id files, with their conditional directives (3.1, 1.5).
//! - [`Lang`]: the pack's translated names (8.4).
//! - [`options`], [`Screens`]: the options the player can change, and how the pack lays them out
//!   on its screens (8.1 to 8.3); [`Pack::with_chosen`] runs the pack with the player's values.
//! - [`preprocess`]: a stage file through `#include` and the GLSL preprocessor, lines mapped back (1.4, 1.5).
//! - [`translate_composite`], [`translate_gbuffers`], [`translate_shadow`]: a program into naga modules and its interface (1.6, 2.2).
//! - [`Config`] and [`draw_buffers`]: the buffer settings and output lists stage files carry (1.7, 6.1).
//! - [`load_post`]: a dimension's `prepare`, `deferred`, `composite` and `final` programs, in order (2.1).
//! - [`load_textures`]: the custom textures `texture.*` and `customTexture.*` name (3.4).
//! - [`Macros`] and [`eval_condition`]: the macros packs test, and the `#if` arithmetic (1.5).
//! - [`Values`]: option values and profiles a player picked, which [`Pack::set_values`] applies (8.1, 8.3).
//! - [`asks_for_identity`]: whether a pack tests `IS_IRIS` / `IRIS_VERSION`, which
//!   [`Macros::set_identity`] defines (Iris-path compatibility, decision D-8).

mod biomes;
mod block_ids;
mod condition;
mod config;
mod custom;
mod discover;
pub mod identity;
mod lang;
mod macros;
mod options;
mod pack;
mod post;
mod preprocess;
mod properties;
mod screens;
mod textures;
mod translate;
mod values;

pub use biomes::{
    category as biome_category, pack_id as biome_pack_id, precipitation as biome_precipitation,
};
pub use block_ids::{BlockIds, BlockLayers, LayerMatch, RenderLayer, TagMembers};
pub use condition::{Conditionals, eval_condition, resolve_defined};
pub use config::{
    BUFFERS, Buffer, Config, Format, HALF_LIVES, Kind, SHADOW_COLORS, Shadow, buffer_index,
    draw_buffers, shadow_color,
};
pub use custom::{Custom, Val};
pub use discover::{Found, candidates, discover};
pub use identity::{
    IRIS_VERSION, asked as asks_for_identity, asked_cancellable as asks_for_identity_cancellable,
};
pub use lang::Lang;
pub use macros::{MC_VERSION, Macros, RENDER_STAGES, render_stage};
pub use options::{
    MAX_OPTION_INCLUDE_BYTES, OptionRead, PackOption, admitted_options_and_switches,
    apply as apply_options, choose as choose_option, chosen_file, chosen_text, options,
    options_from_admitted, options_from_sources, parse_chosen, properties_from_admitted,
    properties_from_sources, properties_macros, read_properties, read_properties_from_sources,
    source_options_and_switches, switches_on, value_options, walk_included_option_files,
    with_options,
};
pub use pack::{Pack, PackError, PackInputs};
pub use post::{
    Blend, BufferObject, BufferSize, CELESTIAL_BLEND, CustomImage, DEVICELESS_INTERFACE_LIMITS,
    Factor, GameInputs, Group, ImageSize, Indirect, ModPackProgram, ModPackProgramRequest,
};
pub use post::{
    ComputeStageAttempt, LoaderRefusal, Post, PostProgram, STARS_BLEND, ShadowCulling, Skipped,
    SkySwitches, TRANSLUCENT_BLEND, dimension_folder, dimension_folder_named, load_post,
    load_post_cancellable, load_post_with_sizes, post_program_fallback_chains,
    post_program_supported, program_enabled_from_sources, program_stages,
};
pub use preprocess::{Diagnostic, Origin, Preprocessed, include_targets, preprocess};
pub use properties::{Entry, Note, Properties, Tonemap};
pub use screens::{Item as ScreenItem, Screens};
pub use textures::{
    CustomTexture, Dim as TextureDim, EVERY_STAGE, PngError, Texels, Texture, TextureSource,
    decode_png, load_textures, resolve_resources, resolve_resources_cancellable,
};
pub use translate::{
    AlphaTest, ComputeProgram, DRAW_UNIFORMS, Error, GbuffersInputs, GeometryInputs, Image,
    Interface, Parts, Program, Sampler, Target, Uniform, WATER_MASK, WATER_PATCHES,
    translate_composite, translate_compute, translate_gbuffers, translate_geometry,
    translate_shadow,
};
pub use translate::{COMPOSITE_QUAD, PACK_MAIN, VERTEX_RUN, composite_input};
pub use values::Values;
