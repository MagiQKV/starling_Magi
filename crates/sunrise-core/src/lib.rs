//! Core simulation primitives targeting the Minecraft Java Edition version in [`version`].
//!
//! Differential parity coverage is tracked in `docs/status.md` and `docs/parity-workflow.md`.
#![deny(unsafe_code)]

pub mod arm_pose;
pub mod biome;
pub mod bounding_box;
pub mod by_id;
pub mod carving;
pub mod character_names;
pub mod color;
pub mod connection_kind;
pub mod crc32;
pub mod density;
pub mod dimension;
pub mod equipment_slot;
pub mod fast_hash;
pub mod game_mode;
pub mod geometry;
pub mod graph;
pub mod identifier;
pub mod java_character;
pub mod java_float_parse;
// The map's slab and table, and Perlin's AVX2 path, are the crate's only unsafe code.
#[allow(unsafe_code)]
pub mod java_hash_map;
pub mod java_hash_set;
pub mod java_number;
pub mod java_string;
pub mod java_uri;
pub mod jmath;
pub mod json_nbt;
pub mod level_id;
pub mod level_key;
pub mod long_byte_open_map;
pub mod long_open_set;
pub mod md5;
pub mod modified_utf8;
pub mod mth;
pub mod nbt;
pub mod neighbour_update;
pub mod no_ai;
pub mod noise;
pub mod paletted;
pub mod position;
pub mod prepared_files;
pub mod prepared_profile;
#[cfg(any(test, feature = "test-support"))]
pub mod prepared_test_support;
pub mod profile;
pub mod random;
pub mod release;
pub mod short_open_set;
pub mod storage;
pub mod text;
pub mod tick_phase;
pub mod ticks;
pub mod trading;
pub mod use_animation;
pub mod uuid;
pub mod vanilla_bytes;
pub mod version;

pub use level_key::LevelKey;
pub use version::VANILLA_VERSION;

/// Queried loot table id before a root roll finishes, or for an unnamed root.
pub const UNKNOWN_LOOT_TABLE: &str = "neoforge:unknown_loot_table";
