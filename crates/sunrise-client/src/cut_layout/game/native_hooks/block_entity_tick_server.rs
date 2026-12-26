#![cfg(test)]
#[cfg(test)]
#[path = "block_entity_tick/tests.rs"]
pub(crate) mod tick_tests;

#[cfg(test)]
#[path = "block_entity_tick/tests_server.rs"]
pub(crate) mod tests;

#[cfg(test)]
#[path = "block_entity_tick/bound_tests.rs"]
pub(crate) mod bound_tests;
