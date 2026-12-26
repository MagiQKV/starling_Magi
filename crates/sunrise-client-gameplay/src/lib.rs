//! Client-only gameplay: what vanilla's client jar adds to the logical side.
// Starling: as Sunrise's, with no `cfg_attr`, which the staging pass's walk takes for a build-gated
// crate root (sunrise-mod-source's `gated`): the C library's `_exit` is sunrise-client-lib's
// (`android::exit_now`).
#![forbid(unsafe_code)]

#[cfg(test)]
mod_platform::__install_engine_test_platform!();

#[macro_use]
extern crate sunrise_gameplay_common;
extern crate sunrise_client_lib as sunrise_client;
pub(crate) use sunrise_client::world_geometry;
// Starling: the app around the game (sunrise-client-lib), by the names Starling's game code used.
#[cfg(target_os = "android")]
pub(crate) use sunrise_client::{android, ha_launcher};
pub(crate) use sunrise_client::{diagnostics, performance};
#[cfg(feature = "client")]
pub use sunrise_theme as theme;
pub mod agent_navigation;
pub mod atlas_slots;
pub mod closest_space;
pub mod command_block_screen;
pub mod dragon_render;
pub mod entity_occlusion;
pub mod frame_autotune;
pub mod hud_gates;
pub mod input_trace;
pub mod mob_ambient;
pub mod mob_light;
pub mod motion_ids;
pub mod occlusion_culling;
pub mod particle_culling;
pub mod profile_lines;
pub mod remote;
pub mod screen_info;
pub mod section_scene;
pub mod subtitles;
pub mod tick_script;
pub mod transient_blocks;
pub mod tutorial;
pub mod upload_pace;

extern crate self as sunrise_client_gameplay;
pub mod game;
#[cfg(all(test, feature = "client"))]
#[path = "../../sunrise-core/src/prepared_test_root.rs"]
pub(crate) mod prepared_test_root;
#[cfg(any(test, feature = "parity-fixtures"))]
mod test_game_dir;

#[cfg(test)]
#[path = "game/mobs/creatures/pearl_tests.rs"]
mod pearl_tests;

/// Fixtures available to the parity dispatcher in this build.
#[cfg(feature = "parity-fixtures")]
pub fn parity_fixtures() -> &'static [(&'static str, fn())] {
    game::client_side::PARITY_FIXTURES
}
