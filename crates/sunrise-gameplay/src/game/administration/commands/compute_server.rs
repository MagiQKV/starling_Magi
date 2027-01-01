#[allow(unused_imports)]
use super::Target;
use serde_json::Value;

impl crate::game::ServerGame<'_> {
    /// A registered provider's definition.
    pub(in crate::game::server_side) fn provider_file(
        &self,
        registry: &str,
        id: &str,
    ) -> Option<Value> {
        let id = sunrise_command::args::normalized(id);
        match registry {
            "minecraft:predicate" => self.server.fns.0.store.predicates.get(id.as_ref()),
            _ => self.active_providers().registry(registry)?.get(id.as_ref()),
        }
        .cloned()
    }
}

use sunrise_gameplay_common::game::tables::GameItems as _;
