//! Engine-independent storage and registration machinery shared by the game and mod API.

pub mod attachments;
pub mod byte_channel;
/// A level's capability generations, which kept capabilities compare (#3446).
pub mod capability_generations;
/// Authoritative list of engine-owned `sunrise:` custom-payload channels.
pub mod engine_channels;
/// Load-owned registry names and numeric slots, without game or API key types.
pub mod registry_keys;
/// Vanilla's entity type ids in registration order, generated from `EntityTypes.java`.
pub mod vanilla_entity_types;

pub mod block_definitions;
pub mod block_entities;
/// Immutable hook subscription bitsets, resolved once at installation.
pub mod subscribers;
/// Session-only watered-area indexes, shared by server gameplay and the mod disable boundary.
pub mod water_tickets;
