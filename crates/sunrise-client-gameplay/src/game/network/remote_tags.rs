//! The server's tags on this client (`ClientPacketListener.handleUpdateTags`, and configuration's
//! `RegistryDataCollector`): install gameplay tags, then notify native mods.
use crate::game::ClientGame;
use std::sync::Arc;
use sunrise_items::items::{Items, TagRegistry};
use sunrise_protocol::{item::Names, packets::configuration::UpdateTags, registry::SyncedNames};

/// The registries whose tags the tag helpers read.
pub(in crate::game) const READ_REGISTRIES: [(&str, TagRegistry); 9] = [
    ("minecraft:block", TagRegistry::Block),
    ("minecraft:item", TagRegistry::Item),
    ("minecraft:fluid", TagRegistry::Fluid),
    ("minecraft:entity_type", TagRegistry::EntityType),
    ("minecraft:worldgen/biome", TagRegistry::Biome),
    ("minecraft:enchantment", TagRegistry::Enchantment),
    ("minecraft:worldgen/structure", TagRegistry::Structure),
    ("minecraft:potion", TagRegistry::Potion),
    ("minecraft:world_clock", TagRegistry::WorldClock),
];
/// The synced registry whose tags `Tags::damage_type_in_tag` reads.
pub(in crate::game) const DAMAGE_TYPE: &str = "minecraft:damage_type";

impl ClientGame<'_> {
    /// `ClientboundUpdateTagsPacket` in play.
    ///
    /// Rebinds synced enchantment and datapack holder sets against the candidate tag snapshot
    /// before publishing any tag or table updates; if either rebind fails, the previous
    /// `registries`, enchantments, datapacks, and tags remain untouched (no partial update).
    pub fn remote_update_tags(&mut self, tags: &UpdateTags) {
        let previous_registries = self
            .client
            .remote
            .as_ref()
            .map(|r| Arc::clone(&r.registries));
        if let Some(r) = self.client.remote.as_mut() {
            Arc::make_mut(&mut r.registries).add_tags(tags);
            r.refresh_fire_damage();
        }
        let rebound_enchantments = if tags.registries.iter().any(|t| {
            matches!(
                t.registry.as_str(),
                "minecraft:item" | "minecraft:enchantment"
            )
        }) && let Some(r) = self.client.remote.as_ref()
        {
            let registries = Arc::clone(&r.registries);
            let builtin = r.builtin.clone();
            match self.bind_remote_enchantments(&registries, Some(&builtin)) {
                Ok(enchantments) => Some(enchantments),
                Err(error) => {
                    if let (Some(r), Some(previous)) =
                        (self.client.remote.as_mut(), previous_registries)
                    {
                        r.registries = previous;
                    }
                    log::warn!(
                        "Sunrise: client UpdateTags enchantment holder-set rebind failed; keeping previous tags and bound sets unchanged: {error}"
                    );
                    return;
                }
            }
        } else {
            None
        };
        let rebound_datapacks = if tags.registries.iter().any(|t| {
            matches!(
                t.registry.as_str(),
                "minecraft:block" | "minecraft:fluid" | "minecraft:worldgen/biome"
            )
        }) && let Some(received) = self
            .client
            .remote
            .as_ref()
            .and_then(|r| r.datapacks.received())
            .cloned()
        {
            match self.bind_client_datapack_set(&received) {
                Ok(bound) => Some(bound),
                Err(error) => {
                    if let (Some(r), Some(previous)) =
                        (self.client.remote.as_mut(), previous_registries)
                    {
                        r.registries = previous;
                    }
                    log::warn!(
                        "Sunrise: client UpdateTags datapack holder-set rebind failed; keeping previous tags and bound sets unchanged: {error}"
                    );
                    return;
                }
            }
        } else {
            None
        };
        if let Some(enchantments) = rebound_enchantments
            && let Some(r) = self.client.remote.as_mut()
        {
            r.enchantments = enchantments;
        }
        if let Some((bound, values)) = rebound_datapacks
            && let Some(r) = self.client.remote.as_mut()
        {
            r.datapacks.replace_received(bound);
            r.datapack_vanilla_values = values;
        }
        self.install_server_items();
        self.client_refresh_infiniburn();
        self.refresh_creative_search_tags();
        self.install_remote_tags();
        self.refresh_tag_meshing();
        if self.common.recipe_tables.server_stations.is_some()
            && tags
                .registries
                .iter()
                .any(|tags| tags.registry == "minecraft:item")
        {
            self.refresh_remote_stonecutter();
        }
        if tags
            .registries
            .iter()
            .any(|tags| tags.registry == "minecraft:timeline")
        {
            if let Some(r) = self.client.remote.as_mut() {
                r.level_environments.clear();
            }
            self.build_level_environments();
            self.sync_timeline_registries();
        }
    }

    pub(in crate::game::client_side) fn refresh_creative_search_tags(&mut self) {
        let tags = self.client.remote.as_ref().and_then(|r| {
            let ids = r.builtin.get("minecraft:item")?;
            let tags = r.registries.tags.get("minecraft:item")?;
            Some(
                tags.iter()
                    .map(|(tag, members)| {
                        let items = members
                            .iter()
                            .filter_map(|&id| ids.name(id).map(str::to_owned))
                            .collect();
                        (tag.clone(), items)
                    })
                    .collect(),
            )
        });
        self.client.creative_screen.0.set_item_tags(tags.as_ref());
    }

    /// Make the server's tags what native mods read, then tell them. Snapshot client
    /// enchant answers only after the tags, rebound parts and tag listeners are published.
    pub fn install_remote_tags(&mut self) {
        if mod_api::__private::mods().is_empty() {
            self.resolve_enchant_particles();
            return;
        }
        let Some(r) = self.client.remote.as_mut() else {
            return;
        };
        let damage_types = r.registries.registries.get(DAMAGE_TYPE);
        if r.registries.tags.is_empty() && damage_types.is_none() {
            r.tags = None;
            self.refresh_recipe_property_context();
            return;
        }
        let names = SyncedNames {
            builtin: &r.builtin,
            dynamic: &r.registries,
        };
        let mut items = Items::empty();
        for (key, registry) in READ_REGISTRIES {
            let Some(tags) = r.registries.tags.get(key) else {
                continue;
            };
            let members = |ids: &[i32]| ids.iter().filter_map(|&id| names.name(key, id)).collect();
            let tags = tags.iter().map(|(tag, ids)| (tag.clone(), members(ids)));
            items.set_tags(registry, tags.collect());
        }
        // The damage type registry and its tags, for `Tags::damage_type_in_tag`. A registry
        // sent with no tag group binds its types with no tags, as vanilla binds received
        // elements whose tag payload was omitted.
        if let Some(types) = damage_types {
            let members = |ids: &[i32]| -> Vec<String> {
                ids.iter()
                    .filter_map(|&id| names.name(DAMAGE_TYPE, id))
                    .collect()
            };
            items.bind_damage_registry(
                types.iter().map(|(name, _)| name.clone()).collect(),
                r.registries
                    .tags
                    .get(DAMAGE_TYPE)
                    .into_iter()
                    .flatten()
                    .map(|(tag, ids)| (tag.clone(), members(ids)))
                    .collect(),
            );
        }
        super::class_tags::install(&mut items, self.common.res.facts());
        // Rebuild scoped parts against the received tags before refreshing state-only facts.
        let mut part_items = self.items().clone();
        let names = items.block_state_names();
        part_items.block_tags = items.block_tags.clone();
        part_items.rebuild_block_tag_flags(names);
        part_items.item_tags = items.item_tags.clone();
        let parts = match self.prepare_parts(&part_items) {
            Ok(parts) => parts,
            Err(error) => {
                log::warn!("Sunrise: client tag parts refused: {error}");
                return;
            }
        };
        if let Some(r) = self.client.remote.as_mut() {
            r.tags = Some(items);
        }
        self.bind_parts(parts);
        self.refresh_recipe_property_context();
        self.announce_data_bound(mod_api::TagsUpdateCause::ClientPacketReceived {
            integrated_server: self.client.integrated.is_some(),
        });
        self.resolve_primary_items();
        self.resolve_enchant_particles();
    }

    /// Recompile tag-based face rules and connected-texture neighbour entries against the synced
    /// `minecraft:block` tags. Remesh loaded sections only when either table changes.
    pub(in crate::game::client_side) fn refresh_tag_meshing(&mut self) {
        let old = &self.client.client_pack.context;
        let connected = &old.mesh.render.connected;
        let face_tags = old.mesh.tables.visibility.has_tag_rules();
        let connect_tags = connected.has_tag_entries();
        if !face_tags && !connect_tags {
            return;
        }
        let block_tags: std::collections::BTreeMap<String, std::collections::BTreeSet<String>> = {
            let Some(r) = self.client.remote.as_ref() else {
                return;
            };
            let names = SyncedNames {
                builtin: &r.builtin,
                dynamic: &r.registries,
            };
            // A server that sends no block tags gives every tag no members.
            r.registries
                .tags
                .get("minecraft:block")
                .into_iter()
                .flatten()
                .map(|(tag, ids)| {
                    let members = ids
                        .iter()
                        .filter_map(|&id| names.name("minecraft:block", id))
                        .collect();
                    (tag.clone(), members)
                })
                .collect()
        };
        let registry = self.common.pack.assets.registry;
        let visibility = if face_tags {
            old.mesh
                .tables
                .visibility
                .rebuild_for_tags(registry, &block_tags)
        } else {
            None
        };
        let masks = if connect_tags {
            connected.entry_masks(registry, &block_tags, old.mesh.tables.connect_masks())
        } else {
            None
        };
        if visibility.is_none() && masks.is_none() {
            return;
        }
        let tables = Arc::new(old.mesh.tables.with_tag_rules(visibility.clone(), masks));
        self.client.client_pack.context =
            Arc::new(sunrise_client_render::streaming::WorkerContext {
                chunk: old.chunk.clone(),
                mesh: sunrise_client_render::streaming::MeshWorkerContext {
                    tables,
                    ..old.mesh.clone()
                },
            });
        if let Some(visibility) = visibility {
            self.client_res()
                .block_entity_render()
                .set_visibility(visibility);
        }
        let context = self.worker_context();
        self.client
            .streaming
            .reload_resources(&mut self.common.world, context);
    }
}

use sunrise_gameplay_common::game::command_registries::CommandRegistriesGameExt1 as _;

use sunrise_gameplay_common::game::tables::GameItems as _;

use sunrise_gameplay_common::game::tables::WorldTablesExt as _;

use sunrise_gameplay_common::game::native_data_bound::NativeDataBoundGameExt1 as _;

#[cfg(test)]
mod update_tags_rebind_tests {
    use super::*;
    use crate::game::native_entity_refs::tests::{run_fresh_cases, with_client_game};
    use sunrise_protocol::{
        connection::Pipe,
        packets::configuration::{RegistryTags, TagEntry, UpdateTags},
    };

    fn item_tags(name: &str, id: i32) -> UpdateTags {
        UpdateTags {
            registries: vec![RegistryTags {
                registry: "minecraft:item".into(),
                tags: vec![TagEntry {
                    name: name.into(),
                    ids: vec![id],
                }],
            }],
        }
    }

    fn sharpness(
        supported_items: serde_json::Value,
    ) -> Vec<(String, Option<sunrise_core::nbt::Tag>)> {
        let definition = serde_json::json!({ "supported_items": supported_items });
        vec![(
            // Not a vanilla id: the client table binds only the server's entries it lacks
            // (`Enchantments::with_entries`), so a vanilla id would bind nothing.
            "test:sharper".into(),
            Some(sunrise_game_data::scoreboard::json_to_tag(&definition)),
        )]
    }

    /// An `UpdateTags` whose enchantment holder-set rebind fails (the synced enchantment names a
    /// holder set kind nobody registered) leaves the tags and the bound enchantments of the
    /// previous update in place.
    #[test]
    #[ignore = "daily"]
    fn failed_update_tags_rebind_rolls_back_registries_with_no_partial_state() {
        if run_fresh_cases(
            "game::client_side::remote_tags::update_tags_rebind_tests::failed_update_tags_rebind_rolls_back_registries_with_no_partial_state",
            "SUNRISE_UPDATE_TAGS_ROLLBACK_CHILD",
            &["game"],
        ) {
            return;
        }
        with_client_game(|game| {
            let (client, _server) = Pipe::pair();
            game.connect_local(client, "UpdateTagsRollback").unwrap();
            let remote = game.client.remote.as_mut().unwrap();
            let sword = remote
                .builtin
                .get("minecraft:item")
                .unwrap()
                .names
                .iter()
                .position(|name| name == "minecraft:diamond_sword")
                .unwrap() as i32;
            Arc::make_mut(&mut remote.registries).registries.insert(
                "minecraft:enchantment".into(),
                sharpness(serde_json::json!({
                    "type": "neoforge:or",
                    "values": ["#minecraft:swords"]
                })),
            );

            game.remote_update_tags(&item_tags("minecraft:swords", sword));
            let remote = game.client.remote.as_ref().unwrap();
            assert!(remote.registries.tags["minecraft:item"].contains_key("minecraft:swords"));
            let bound = remote.enchantments.clone();
            assert!(bound.is_some(), "the first update bound the enchantments");

            // The enchantment now names an unresolvable kind, so the next update cannot rebind.
            let remote = game.client.remote.as_mut().unwrap();
            Arc::make_mut(&mut remote.registries).registries.insert(
                "minecraft:enchantment".into(),
                sharpness(serde_json::json!({ "type": "unknown:missing_kind" })),
            );
            game.remote_update_tags(&item_tags("minecraft:axes", sword));
            let remote = game.client.remote.as_ref().unwrap();
            let tags = &remote.registries.tags["minecraft:item"];
            assert!(tags.contains_key("minecraft:swords"));
            assert!(!tags.contains_key("minecraft:axes"));
            assert!(match (&remote.enchantments, &bound) {
                (Some(now), Some(before)) => Arc::ptr_eq(now, before),
                (None, None) => true,
                _ => false,
            });
        });
    }
}
