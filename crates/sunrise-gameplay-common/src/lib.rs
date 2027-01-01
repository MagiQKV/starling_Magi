//! Portable gameplay rules and data shared across both logical sides.
#![forbid(unsafe_code)]

#[cfg(all(test, not(feature = "alloc-count"), not(feature = "system-allocator")))]
#[global_allocator]
static TEST_ALLOCATOR: sunrise_threads::allocation_count::Allocator =
    sunrise_threads::allocation_count::ALLOCATOR;

#[cfg(test)]
mod_platform::__install_engine_test_platform!();

#[cfg(all(test, not(feature = "alloc-count"), not(feature = "system-allocator")))]
#[test]
fn test_allocator_observes_heap_allocations() {
    let (_boxed, allocs) = sunrise_threads::allocation_count::measure(|| Box::new([0u8; 64]));
    assert!(allocs > 0, "expected active test allocation counter");
}

pub mod brushing;
pub mod cauldron_contents;
pub mod chests;
pub mod class_tags;
pub mod closest_space;
pub mod command_blocks;
pub mod container_openers;
pub mod crash_save;
pub mod execution_role;
pub mod game_master_blocks;
pub mod game_modes;
pub mod game_tests;
pub mod glide_wear;
pub mod hit;
pub mod hoppers;
pub mod interaction_shapes;
pub mod inventory_tick;
pub mod lan;
pub mod leash_knot;
pub mod lectern;
pub mod minecart_cells;
pub mod minecart_seat;
pub mod mount_rules;
pub mod painting_variants;
pub mod particle_options;
pub mod potent_sulfur;
pub mod projectile_spawned_validation;
pub mod projectile_world;
#[cfg(any(test, feature = "test-support"))]
pub mod proof;
pub mod smithing_icons;
pub mod stats;
pub mod structure_blocks;
pub mod structures;
pub mod test_blocks;
pub mod test_entities;
pub mod test_environments;
pub mod test_instances;
pub mod world_clock;
pub mod worn_boots;

extern crate self as sunrise_gameplay_common;
pub mod game;
#[cfg(any(test, feature = "test-support"))]
#[path = "../../sunrise-core/src/prepared_test_root.rs"]
pub(crate) mod prepared_test_root;
#[cfg(any(test, feature = "parity-fixtures"))]
mod test_game_dir;

#[cfg(any(test, feature = "parity-fixtures"))]
#[path = "game/parity_fixtures.rs"]
#[doc(hidden)]
pub mod parity_fixture_cli;

#[cfg(feature = "parity-fixtures")]
include!(concat!(env!("OUT_DIR"), "/parity_fixtures.rs"));

/// Fixtures available to the parity dispatcher in this build.
#[cfg(feature = "parity-fixtures")]
pub fn parity_fixtures() -> &'static [(&'static str, fn())] {
    PARITY_FIXTURES
}
