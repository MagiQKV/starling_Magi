//! Unified W1 entity store, identity, synced data, riding, authority and codec contracts.
pub mod barrier;
pub mod base;
pub mod classes_generated;
pub mod codec;
pub mod cold;
pub mod column;
pub mod departures;
pub mod entity_store;
pub mod family;
pub mod journal;
pub mod key;
pub mod level_lifetime;
pub mod move_gate;
pub mod occupant;
pub mod owner;
pub mod query;
pub mod riding;
pub mod riding_authority;
#[allow(clippy::reversed_empty_ranges)] // the frozen index writes empty `1..=0` ranges on purpose
pub mod section_index;
pub mod sim_caps;
pub mod synced;
pub mod tags;
pub mod tick_list;
