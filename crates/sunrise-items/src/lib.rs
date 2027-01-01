//! Blocks and items as the client knows them, below gameplay: block facts
//! (`blocks`), item stacks and definitions (`items`), their data components
//! (`item_data`), mining speed (`mining`), enchantments, cooldowns, bundles and
//! item stacks in NBT.
//! sunrise-client re-exports each module under its old path
//! (`sunrise_client::items`, ...).
#![forbid(unsafe_code)]
pub mod banner_layer;
pub mod blocks;
pub mod bundle;
pub mod content_namespaces;
pub mod cooldowns;
pub mod creative_catalog;
pub mod durability;
pub mod enchant;
pub mod equipment;
pub mod firework;
pub mod flowers;
pub mod item_abilities;
pub mod item_data;
pub mod item_nbt;
pub mod items;
pub mod kinetic_weapon;
mod loot_candidate;
pub mod loot_caps;
#[cfg(test)]
mod loot_predicate_tests;
mod loot_tags;
pub mod mining;
pub mod native_enchantment_hooks;
#[cfg(test)]
#[path = "../../sunrise-core/src/prepared_test_root.rs"]
pub(crate) mod prepared_test_root;
#[cfg(test)]
mod primary_items;
pub mod properties;
pub mod random_sequences;
pub mod recipe_filters;
pub mod recipe_sources;
pub mod use_animation;
pub use loot_candidate::LootCandidate;
pub use sunrise_game_data::Result;
