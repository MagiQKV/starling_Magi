//! The server's tags on this client (`ClientPacketListener.handleUpdateTags`, and configuration's
//! `RegistryDataCollector`): install gameplay tags, then notify native mods.
use crate::game::ClientGame;
use std::sync::Arc;
use sunrise_core::identifier::Identifier;
use sunrise_game_data::tags::{RegistrySource, TagGeneration, TagSources};
use sunrise_gameplay_common::game::PreparedParts;
use sunrise_items::items::{Items, TagRegistry};
use sunrise_protocol::{
    item::Names,
    packets::configuration::UpdateTags,
    registry::{Builtin, Dynamic, SyncedNames},
};
use sunrise_world::rows::RowRegistry;

/// The registries whose tags the tag helpers read.
pub(in crate::game) const READ_REGISTRIES: [(&str, TagRegistry); 10] = [
    ("minecraft:block", TagRegistry::Block),
    ("minecraft:item", TagRegistry::Item),
    ("minecraft:fluid", TagRegistry::Fluid),
    ("minecraft:entity_type", TagRegistry::EntityType),
    ("minecraft:worldgen/biome", TagRegistry::Biome),
    ("minecraft:enchantment", TagRegistry::Enchantment),
    ("minecraft:instrument", TagRegistry::Instrument),
    ("minecraft:worldgen/structure", TagRegistry::Structure),
    ("minecraft:potion", TagRegistry::Potion),
    ("minecraft:world_clock", TagRegistry::WorldClock),
];
/// The synced registry whose tags `Tags::damage_type_in_tag` reads.
pub(in crate::game) const DAMAGE_TYPE: &str = "minecraft:damage_type";

/// The registries a tag generation binds, with the synced registry each one reads.
const GENERATION_REGISTRIES: [(RowRegistry, &str); 4] = [
    (RowRegistry::ENTITY_TYPE, "minecraft:entity_type"),
    (RowRegistry::DAMAGE_TYPE, DAMAGE_TYPE),
    (RowRegistry::BLOCK, "minecraft:block"),
    (RowRegistry::ITEM, "minecraft:item"),
];

/// A registry's entry names by network id: the built-in table, else the one the server synced.
fn synced_names<'a>(builtin: &'a Builtin, dynamic: &'a Dynamic, key: &str) -> Vec<&'a str> {
    match builtin.get(key) {
        Some(ids) => ids.names.iter().map(String::as_str).collect(),
        None => dynamic
            .registries
            .get(key)
            .map_or_else(Vec::new, |entries| {
                entries.iter().map(|(name, _)| name.as_str()).collect()
            }),
    }
}

/// Binds a new tag generation from the received registries and their tags: a row is the entry's network id.
pub(in crate::game) fn bind_synced_tag_generation(
    builtin: &Builtin,
    dynamic: &Dynamic,
) -> TagGeneration {
    let mut rows = Vec::new();
    let mut sources = TagSources {
        entity_keys: TagSources::registered_entity_keys(),
        ..TagSources::default()
    };
    for (registry, key) in GENERATION_REGISTRIES {
        let names = synced_names(builtin, dynamic, key);
        let synced = names.iter().enumerate();
        rows.extend(synced.map(|(row, name)| (registry, *name, row as u32)));
        let id_at = |id: i32| {
            let name = names.get(usize::try_from(id).ok()?)?;
            Identifier::parse(name).ok()
        };
        let tags = dynamic.tags.get(key).into_iter().flatten();
        let source = RegistrySource {
            ids: names
                .iter()
                .filter_map(|n| Identifier::parse(n).ok())
                .collect(),
            tags: tags
                .filter_map(|(tag, ids)| {
                    Some((
                        Identifier::parse(tag).ok()?,
                        ids.iter().filter_map(|&i| id_at(i)).collect(),
                    ))
                })
                .collect(),
        };
        match registry {
            RowRegistry::ENTITY_TYPE => sources.entity_type = source,
            RowRegistry::DAMAGE_TYPE => sources.damage_type = source,
            RowRegistry::BLOCK => sources.block = source,
            _ => sources.item = source,
        }
    }
    TagGeneration::bind_with_rows(rows, &sources)
}

/// The `minecraft:damage_type` registry data a test server syncs before play: ids only, as a client that knows the vanilla pack receives them, of every type a built-in `DamageSources` constructor picks.
#[cfg(any(test, feature = "test-support"))]
pub fn built_in_damage_types() -> sunrise_protocol::packets::configuration::RegistryData {
    use sunrise_protocol::packets::configuration::{RegistryData, RegistryEntry};
    RegistryData {
        registry: DAMAGE_TYPE.into(),
        entries: sunrise_sim::mobs::DamageKind::built_in_type_ids()
            .into_iter()
            .map(|id| RegistryEntry {
                id: id.into(),
                data: None,
            })
            .collect(),
    }
}

/// The synced registries with a tag packet applied and the generation bound from them, validated as one value.
pub(in crate::game) struct StagedTags {
    registries: Arc<Dynamic>,
    generation: Arc<TagGeneration>,
}

/// Binds the synced registries' generation and refuses one lacking a type `ClientLevel`'s `new DamageSources` looks up eagerly.
pub(in crate::game) fn bind_valid_generation(
    builtin: &Builtin,
    registries: &Dynamic,
) -> Result<Arc<TagGeneration>, String> {
    let generation = bind_synced_tag_generation(builtin, registries);
    sunrise_sim::mobs::DamageKind::require_rows(&generation).map_err(|error| error.to_string())?;
    Ok(Arc::new(generation))
}

/// The mod-facing tables of one tag update, built before anything is published.
pub(in crate::game) enum StagedTables {
    Unchanged,
    ParticlesOnly,
    Cleared,
    Bound {
        items: Box<Items>,
        parts: PreparedParts,
    },
}

/// The candidate for `update` over `current`, bound and validated before anything on `Remote` changes.
pub(in crate::game) fn stage_tags(
    builtin: &Builtin,
    current: &Arc<Dynamic>,
    update: &UpdateTags,
) -> Result<StagedTags, String> {
    let mut registries = Arc::clone(current);
    Arc::make_mut(&mut registries).add_tags(update);
    let generation = bind_valid_generation(builtin, &registries)?;
    Ok(StagedTags {
        registries,
        generation,
    })
}

impl ClientGame<'_> {
    /// `ClientboundUpdateTagsPacket` in play.
    ///
    /// Stages the candidate registries, tag generation and mod-facing tables (parts included), then
    /// rebinds synced enchantment and datapack holder sets against them, before publishing anything;
    /// if any step is refused, the previous `registries`, generation, enchantments, datapacks,
    /// tags and parts remain untouched (no partial update).
    pub fn remote_update_tags(&mut self, lp: &mut crate::game::ClientTurn, tags: &UpdateTags) {
        let (candidate, generation, tables) = {
            let Some(r) = self.client.remote.as_ref() else {
                return;
            };
            let staged = match stage_tags(&r.builtin, &r.registries, tags) {
                Ok(staged) => staged,
                Err(error) => {
                    log::error!(
                        "Sunrise: client UpdateTags generation refused; keeping previous tags and bound sets unchanged: {error}"
                    );
                    return;
                }
            };
            let tables = match self.stage_remote_tag_tables(&r.builtin, &staged.registries) {
                Ok(tables) => tables,
                Err(error) => {
                    log::warn!(
                        "Sunrise: client UpdateTags tag parts refused; keeping previous tags and bound sets unchanged: {error}"
                    );
                    return;
                }
            };
            (staged.registries, staged.generation, tables)
        };
        let Some(r) = self.client.remote.as_mut() else {
            return;
        };
        let previous_registries = r.replace_synced_registries(candidate);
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
                    if let Some(r) = self.client.remote.as_mut() {
                        r.replace_synced_registries(previous_registries);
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
                    if let Some(r) = self.client.remote.as_mut() {
                        r.replace_synced_registries(previous_registries);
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
        if let Some(r) = self.client.remote.as_mut() {
            r.tag_generation = Some(generation);
            if let Some(enchantments) = rebound_enchantments {
                r.enchantments = enchantments;
            }
            if let Some((bound, values)) = rebound_datapacks {
                r.datapacks.replace_received(bound);
                r.datapack_vanilla_values = values;
            }
        }
        self.install_server_items();
        self.client_refresh_infiniburn(lp);
        self.refresh_creative_search_tags();
        self.publish_remote_tag_tables(lp, tables);
        self.refresh_tag_meshing(lp);
        if self.common.recipe_tables.server_stations.is_some()
            && tags
                .registries
                .iter()
                .any(|tags| tags.registry == "minecraft:item")
        {
            self.refresh_remote_stonecutter(lp);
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

    /// Stages the configured registries' tag generation, parts and mod tables, then publishes them atomically.
    pub(in crate::game) fn try_install_remote_tags(
        &mut self,
        lp: &mut crate::game::ClientTurn,
    ) -> Result<(), String> {
        let (generation, tables, fallback_parts) = self.stage_configured_tags()?;
        if let (Some(r), Some(generation)) = (self.client.remote.as_mut(), generation) {
            r.tag_generation = Some(generation);
        }
        if let Some(parts) = fallback_parts {
            self.install_parts(lp, parts);
        }
        self.publish_remote_tag_tables(lp, tables);
        Ok(())
    }

    /// Stages the configured registries' tag generation and tables, logging any refusal without partial state.
    pub fn install_remote_tags(&mut self, lp: &mut crate::game::ClientTurn) {
        if let Err(error) = self.try_install_remote_tags(lp) {
            log::error!("Sunrise: synced tags refused; keeping previous tags unchanged: {error}");
        }
    }

    fn stage_configured_tags(
        &self,
    ) -> Result<
        (
            Option<Arc<TagGeneration>>,
            StagedTables,
            Option<PreparedParts>,
        ),
        String,
    > {
        let Some(r) = self.client.remote.as_ref() else {
            let tables = if mod_api::__private::mods().is_empty() {
                StagedTables::ParticlesOnly
            } else {
                StagedTables::Unchanged
            };
            return Ok((None, tables, None));
        };
        let generation = bind_valid_generation(&r.builtin, &r.registries)?;
        let tables = self.stage_remote_tag_tables(&r.builtin, &r.registries)?;
        let fallback_parts = match &tables {
            StagedTables::Bound { .. } => None,
            _ => Some(
                self.prepare_parts(self.items())
                    .map_err(|error| error.to_string())?,
            ),
        };
        Ok((Some(generation), tables, fallback_parts))
    }

    /// Builds everything native mods read from `registries`' tags, parts included, without changing any state.
    pub(in crate::game) fn stage_remote_tag_tables(
        &self,
        builtin: &Builtin,
        registries: &Dynamic,
    ) -> Result<StagedTables, String> {
        if mod_api::__private::mods().is_empty() {
            return Ok(StagedTables::ParticlesOnly);
        }
        let damage_types = registries.registries.get(DAMAGE_TYPE);
        if registries.tags.is_empty() && damage_types.is_none() {
            return Ok(StagedTables::Cleared);
        }
        let names = SyncedNames {
            builtin,
            dynamic: registries,
        };
        let mut items = Items::empty();
        for (key, registry) in READ_REGISTRIES {
            let Some(tags) = registries.tags.get(key) else {
                continue;
            };
            let members = |ids: &[i32]| ids.iter().filter_map(|&id| names.name(key, id)).collect();
            let tags = tags.iter().map(|(tag, ids)| (tag.clone(), members(ids)));
            items.set_tags(registry, tags.collect());
        }
        // A registry sent with no tag group binds its types with no tags, as vanilla binds received elements.
        if let Some(types) = damage_types {
            let members = |ids: &[i32]| -> Vec<String> {
                ids.iter()
                    .filter_map(|&id| names.name(DAMAGE_TYPE, id))
                    .collect()
            };
            items.bind_damage_registry(
                types.iter().map(|(name, _)| name.clone()).collect(),
                registries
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
        let parts = self
            .prepare_parts(&part_items)
            .map_err(|error| error.to_string())?;
        Ok(StagedTables::Bound {
            items: Box::new(items),
            parts,
        })
    }

    /// Makes the staged tables what native mods read, then tells them; nothing here can refuse.
    pub(in crate::game) fn publish_remote_tag_tables(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        tables: StagedTables,
    ) {
        match tables {
            StagedTables::Unchanged => {}
            StagedTables::ParticlesOnly => self.resolve_enchant_particles(lp),
            StagedTables::Cleared => {
                if let Some(r) = self.client.remote.as_mut() {
                    r.tags = None;
                }
                self.refresh_recipe_property_context();
            }
            StagedTables::Bound { items, parts } => {
                if let Some(r) = self.client.remote.as_mut() {
                    r.tags = Some(*items);
                }
                self.bind_parts(lp, parts);
                self.refresh_recipe_property_context();
                self.announce_data_bound(
                    lp,
                    mod_api::TagsUpdateCause::ClientPacketReceived {
                        integrated_server: self.client.integrated.is_some(),
                    },
                );
                self.resolve_primary_items(lp);
                self.resolve_enchant_particles(lp);
            }
        }
    }

    /// Recompile tag-based face rules and connected-texture neighbour entries against the synced
    /// `minecraft:block` tags. Remesh loaded sections only when either table changes.
    pub(in crate::game::client_side) fn refresh_tag_meshing(
        &mut self,
        lp: &mut crate::game::ClientTurn,
    ) {
        let old = &self.client.client_pack.context;
        let connected = &old.mesh.render.connected;
        let face_tags = old.mesh.tables.visibility.has_tag_rules();
        let connect_tags = connected.has_tag_entries();
        if !face_tags && !connect_tags {
            return;
        }
        // LOOKUP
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
            .reload_resources(&mut lp.common.lv.world, context);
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
    use mod_api::{BlockPart, Hooks, ModEntry, Mods, Registrar, RegistrationContext};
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

    /// The damage types a server syncs in configuration, which a session over an idle pipe never receives.
    fn sync_damage_types(game: &mut ClientGame<'_>) {
        let remote = game.client.remote.as_mut().unwrap();
        Arc::make_mut(&mut remote.registries).add(built_in_damage_types());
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
            game.with_here(|game, lp| {
                let (client, _server) = Pipe::pair();
                game.connect_local(lp, client, "UpdateTagsRollback")
                    .unwrap();
                sync_damage_types(game);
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

                game.remote_update_tags(lp, &item_tags("minecraft:swords", sword));
                let remote = game.client.remote.as_ref().unwrap();
                assert!(remote.registries.tags["minecraft:item"].contains_key("minecraft:swords"));
                let bound = remote.enchantments.clone();
                assert!(bound.is_some(), "the first update bound the enchantments");
                let generation = remote.tag_generation().cloned().unwrap();

                // The enchantment now names an unresolvable kind, so the next update cannot rebind.
                let remote = game.client.remote.as_mut().unwrap();
                Arc::make_mut(&mut remote.registries).registries.insert(
                    "minecraft:enchantment".into(),
                    sharpness(serde_json::json!({ "type": "unknown:missing_kind" })),
                );
                game.remote_update_tags(lp, &item_tags("minecraft:axes", sword));
                let remote = game.client.remote.as_ref().unwrap();
                let tags = &remote.registries.tags["minecraft:item"];
                assert!(tags.contains_key("minecraft:swords"));
                assert!(!tags.contains_key("minecraft:axes"));
                assert!(match (&remote.enchantments, &bound) {
                    (Some(now), Some(before)) => Arc::ptr_eq(now, before),
                    (None, None) => true,
                    _ => false,
                });
                assert!(Arc::ptr_eq(remote.tag_generation().unwrap(), &generation));
            });
        });
    }

    /// An `UpdateTags` over a damage type registry lacking a built-in type is refused whole: the
    /// prior generation, tags and bound enchantments stay, though the packet carries new tags.
    #[test]
    #[ignore = "daily"]
    fn update_tags_refused_for_a_missing_damage_type_keeps_the_prior_published_state() {
        if run_fresh_cases(
            "game::client_side::remote_tags::update_tags_rebind_tests::update_tags_refused_for_a_missing_damage_type_keeps_the_prior_published_state",
            "SUNRISE_UPDATE_TAGS_REFUSAL_CHILD",
            &["game"],
        ) {
            return;
        }
        with_client_game(|game| {
            game.with_here(|game, lp| {
                let (client, _server) = Pipe::pair();
                game.connect_local(lp, client, "UpdateTagsRefusal").unwrap();
                sync_damage_types(game);
                let remote = game.client.remote.as_ref().unwrap();
                let sword = remote
                    .builtin
                    .get("minecraft:item")
                    .unwrap()
                    .names
                    .iter()
                    .position(|name| name == "minecraft:diamond_sword")
                    .unwrap() as i32;

                game.remote_update_tags(lp, &item_tags("minecraft:swords", sword));
                let remote = game.client.remote.as_ref().unwrap();
                let generation = remote.tag_generation().cloned().unwrap();
                let registries = Arc::clone(&remote.registries);
                let enchantments = remote.enchantments.clone();

                let remote = game.client.remote.as_mut().unwrap();
                let lacking = Arc::make_mut(&mut remote.registries);
                lacking
                    .registries
                    .get_mut(DAMAGE_TYPE)
                    .unwrap()
                    .retain(|(name, _)| name != "minecraft:in_fire");
                let candidate = Arc::clone(&remote.registries);
                game.remote_update_tags(lp, &item_tags("minecraft:axes", sword));
                let remote = game.client.remote.as_ref().unwrap();
                assert!(Arc::ptr_eq(remote.tag_generation().unwrap(), &generation));
                assert!(Arc::ptr_eq(&remote.registries, &candidate));
                assert!(!remote.registries.tags["minecraft:item"].contains_key("minecraft:axes"));
                assert!(remote.registries.tags["minecraft:item"].contains_key("minecraft:swords"));
                assert_ne!(remote.registries.registries, registries.registries);
                assert!(match (&remote.enchantments, &enchantments) {
                    (Some(now), Some(before)) => Arc::ptr_eq(now, before),
                    (None, None) => true,
                    _ => false,
                });
            });
        });
    }

    fn reconfigure_with(
        game: &mut ClientGame<'_>,
        lp: &mut crate::game::ClientTurn,
        sent: Dynamic,
    ) {
        let mut turn =
            crate::game::client_side::remote_client::ingress_state::ListenerTurn::default();
        game.handle_remote_event(
            lp,
            sunrise_client_lib::net::Event::Reconfigured {
                registries: Arc::new(sent),
                datapacks: Default::default(),
                custom_registries: Default::default(),
            },
            &mut turn,
        )
        .unwrap();
    }

    /// Needs the `Event::Reconfigured` arm to merge over the live registries (`Dynamic::reconfigured`).
    #[test]
    #[ignore = "daily"]
    fn empty_reconfiguration_keeps_play_tags_and_sent_tags_replace_them() {
        if run_fresh_cases(
            "game::client_side::remote_tags::update_tags_rebind_tests::empty_reconfiguration_keeps_play_tags_and_sent_tags_replace_them",
            "SUNRISE_RECONFIG_LIVE_TAGS_CHILD",
            &["game"],
        ) {
            return;
        }
        with_client_game(|game| {
            game.with_here(|game, lp| {
                let (client, _server) = Pipe::pair();
                game.connect_local(lp, client, "ReconfigLiveTags").unwrap();
                sync_damage_types(game);
                let sword = game
                    .client
                    .remote
                    .as_ref()
                    .unwrap()
                    .builtin
                    .get("minecraft:item")
                    .unwrap()
                    .names
                    .iter()
                    .position(|name| name == "minecraft:diamond_sword")
                    .unwrap() as i32;
                game.remote_update_tags(lp, &item_tags("minecraft:play_accepted", sword));
                let item = |game: &ClientGame<'_>, tag: &str| {
                    game.client
                        .remote
                        .as_ref()
                        .unwrap()
                        .registries
                        .tag("minecraft:item", tag)
                        .map(<[i32]>::to_vec)
                };
                assert_eq!(item(game, "minecraft:play_accepted"), Some(vec![sword]));

                reconfigure_with(game, lp, Dynamic::default());
                assert_eq!(
                    item(game, "minecraft:play_accepted"),
                    Some(vec![sword]),
                    "an empty reconfiguration keeps the live tags"
                );
                let remote = game.client.remote.as_ref().unwrap();
                assert_eq!(
                    remote.registries.len(DAMAGE_TYPE),
                    built_in_damage_types().entries.len()
                );

                let mut sent = Dynamic::default();
                sent.add_tags(&item_tags("minecraft:resent", sword));
                reconfigure_with(game, lp, sent);
                assert_eq!(item(game, "minecraft:play_accepted"), None);
                assert_eq!(item(game, "minecraft:resent"), Some(vec![sword]));
            });
        });
    }

    struct Guard;
    #[mod_api::sunrise_part]
    impl BlockPart for Guard {}

    /// A mod whose block part names `self.0`: a block the game lacks makes parts preparation refuse.
    struct Reserve(&'static str);
    #[mod_api::__subscriptions]
    impl Hooks for Reserve {
        fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
            let block = r.block_key(self.0);
            r.block_part(block, Guard);
        }
    }

    fn reserve(block: &'static str) -> Mods {
        vec![ModEntry::new("reserve", Box::new(Reserve(block)))].into()
    }

    /// Binds the game to a fresh registry wrapper, whose worker slot the current mods' block keys can claim.
    fn resolve_block_keys_for_mods(game: &mut ClientGame<'_>) {
        let old = &game.common.pack.assets;
        let registry = old.registry.fork_wrapper();
        let assets = sunrise_level::assets::Assets {
            registry,
            properties: old.properties.clone(),
            material_states: old.material_states,
            blocks_fluid_flow: old.blocks_fluid_flow.clone(),
        };
        game.common.pack.assets = Arc::new(assets);
        let _ =
            sunrise_gameplay_common::game::api_values::resolve_block_keys_from_registry(registry);
    }

    fn update_with(
        game: &mut ClientGame<'_>,
        lp: &mut crate::game::ClientTurn,
        block: &'static str,
        tags: &UpdateTags,
    ) {
        let mods = reserve(block);
        mod_platform::testing::with_mods(mods.clone(), || {
            mod_platform::__private::part_tests::install_parts_fixture(&mods).unwrap();
            resolve_block_keys_for_mods(game);
            game.remote_update_tags(lp, tags);
        });
    }

    /// A mod part naming a block the game lacks refuses at parts preparation, after every earlier
    /// step passed: the prior generation, registries, gameplay tags and mod-facing tags all stay.
    #[test]
    #[ignore = "daily"]
    fn update_tags_refused_by_late_parts_keeps_the_whole_prior_published_state() {
        if run_fresh_cases(
            "game::client_side::remote_tags::update_tags_rebind_tests::update_tags_refused_by_late_parts_keeps_the_whole_prior_published_state",
            "SUNRISE_UPDATE_TAGS_PARTS_CHILD",
            &["game"],
        ) {
            return;
        }
        with_client_game(|game| {
            game.with_here(|game, lp| {
                let (client, _server) = Pipe::pair();
                game.connect_local(lp, client, "UpdateTagsParts").unwrap();
                sync_damage_types(game);
                let remote = game.client.remote.as_ref().unwrap();
                let sword = remote
                    .builtin
                    .get("minecraft:item")
                    .unwrap()
                    .names
                    .iter()
                    .position(|name| name == "minecraft:diamond_sword")
                    .unwrap() as i32;

                update_with(
                    game,
                    lp,
                    "minecraft:stone",
                    &item_tags("minecraft:swords", sword),
                );
                let remote = game.client.remote.as_ref().unwrap();
                let tags = remote
                    .tags
                    .as_ref()
                    .expect("the first update bound the tables");
                let item_tags_before = tags.item_tags.clone();
                let generation = remote.tag_generation().cloned().unwrap();
                let registries = Arc::clone(&remote.registries);
                let gameplay = game.common.server_items.clone().unwrap();

                update_with(
                    game,
                    lp,
                    "test:missing_block",
                    &item_tags("minecraft:axes", sword),
                );
                let remote = game.client.remote.as_ref().unwrap();
                assert!(Arc::ptr_eq(remote.tag_generation().unwrap(), &generation));
                assert!(Arc::ptr_eq(&remote.registries, &registries));
                assert!(!remote.registries.tags["minecraft:item"].contains_key("minecraft:axes"));
                assert_eq!(remote.tags.as_ref().unwrap().item_tags, item_tags_before);
                assert!(Arc::ptr_eq(
                    game.common.server_items.as_ref().unwrap(),
                    &gameplay
                ));
            });
        });
    }

    fn configured_registries(item_tag: &str, sword: i32, include_in_fire: bool) -> Arc<Dynamic> {
        let mut damage_types = built_in_damage_types();
        if !include_in_fire {
            damage_types
                .entries
                .retain(|entry| entry.id != "minecraft:in_fire");
        }
        let mut dynamic = Dynamic::default();
        dynamic.add(damage_types);
        dynamic.add_tags(&item_tags(item_tag, sword));
        Arc::new(dynamic)
    }

    fn publish_configured_with(
        game: &mut ClientGame<'_>,
        lp: &mut crate::game::ClientTurn,
        block: &'static str,
        registries: Arc<Dynamic>,
    ) -> Result<(), crate::game::client_side::remote_client::connection::ConfigurationRefusal> {
        let mods = reserve(block);
        mod_platform::testing::with_mods(mods.clone(), || {
            mod_platform::__private::part_tests::install_parts_fixture(&mods).unwrap();
            resolve_block_keys_for_mods(game);
            game.publish_configured_registries(
                lp,
                registries,
                Default::default(),
                Default::default(),
            )
        })
    }

    /// Refused reconfiguration keeps the prior generation, registries, gameplay tables and mod tags intact.
    #[test]
    #[ignore = "daily"]
    fn reconfiguration_refusal_from_prior_generation_keeps_state_and_disconnects() {
        if run_fresh_cases(
            "game::client_side::remote_tags::update_tags_rebind_tests::reconfiguration_refusal_from_prior_generation_keeps_state_and_disconnects",
            "SUNRISE_RECONFIG_REFUSAL_CHILD",
            &["game"],
        ) {
            return;
        }
        with_client_game(|game| {
            game.with_here(|game, lp| {
                let (client, _server) = Pipe::pair();
                game.connect_local(lp, client, "ReconfigRefusal").unwrap();
                let sword = game
                    .client
                    .remote
                    .as_ref()
                    .unwrap()
                    .builtin
                    .get("minecraft:item")
                    .unwrap()
                    .names
                    .iter()
                    .position(|name| name == "minecraft:diamond_sword")
                    .unwrap() as i32;

                let initial = configured_registries("minecraft:swords", sword, true);
                if let Err(
                    crate::game::client_side::remote_client::connection::ConfigurationRefusal::Registry(reason)
                    | crate::game::client_side::remote_client::connection::ConfigurationRefusal::DatapackVanillaValues(reason),
                ) = publish_configured_with(game, lp, "minecraft:stone", initial)
                {
                    panic!("initial publish_configured_with refused: {reason}");
                }

                let remote = game.client.remote.as_ref().unwrap();
                let generation = remote.tag_generation().cloned().unwrap();
                let registries = Arc::clone(&remote.registries);
                let item_tags_before = remote.tags.as_ref().unwrap().item_tags.clone();
                let gameplay = game.common.server_items.clone().unwrap();

                let late_parts_candidate = configured_registries("minecraft:axes", sword, true);
                assert!(matches!(
                    publish_configured_with(game, lp, "test:missing_block", late_parts_candidate),
                    Err(crate::game::client_side::remote_client::connection::ConfigurationRefusal::Registry(_))
                ));
                let remote = game.client.remote.as_ref().unwrap();
                assert!(Arc::ptr_eq(remote.tag_generation().unwrap(), &generation));
                assert!(Arc::ptr_eq(&remote.registries, &registries));
                assert!(!remote.registries.tags["minecraft:item"].contains_key("minecraft:axes"));
                assert_eq!(remote.tags.as_ref().unwrap().item_tags, item_tags_before);
                assert!(Arc::ptr_eq(
                    game.common.server_items.as_ref().unwrap(),
                    &gameplay
                ));

                let missing_damage_candidate =
                    configured_registries("minecraft:axes", sword, false);
                assert!(matches!(
                    publish_configured_with(
                        game,
                        lp,
                        "minecraft:stone",
                        Arc::clone(&missing_damage_candidate)
                    ),
                    Err(crate::game::client_side::remote_client::connection::ConfigurationRefusal::Registry(_))
                ));
                let remote = game.client.remote.as_ref().unwrap();
                assert!(Arc::ptr_eq(remote.tag_generation().unwrap(), &generation));
                assert!(Arc::ptr_eq(&remote.registries, &registries));
                assert_eq!(remote.tags.as_ref().unwrap().item_tags, item_tags_before);
                assert!(Arc::ptr_eq(
                    game.common.server_items.as_ref().unwrap(),
                    &gameplay
                ));

                let mut turn =
                    crate::game::client_side::remote_client::ingress_state::ListenerTurn::default();
                game.handle_remote_event(
                    lp,
                    sunrise_client_lib::net::Event::Reconfigured {
                        registries: missing_damage_candidate,
                        datapacks: Default::default(),
                        custom_registries: Default::default(),
                    },
                    &mut turn,
                )
                .unwrap();
                assert!(game.client.remote.is_none());
            });
        });
    }
}

#[cfg(test)]
mod staged_tags_tests {
    use super::*;
    use sunrise_protocol::packets::configuration::{
        RegistryData, RegistryEntry, RegistryTags, TagEntry,
    };

    const HEAT: &str = "test:heat";
    const IN_FIRE: &str = "minecraft:in_fire";

    fn required() -> Vec<&'static str> {
        sunrise_sim::mobs::DamageKind::built_in_type_ids()
    }

    fn synced(order: &[&str]) -> Arc<Dynamic> {
        let mut dynamic = Dynamic::default();
        dynamic.add(RegistryData {
            registry: DAMAGE_TYPE.into(),
            entries: order
                .iter()
                .map(|name| RegistryEntry {
                    id: (*name).into(),
                    data: None,
                })
                .collect(),
        });
        Arc::new(dynamic)
    }

    fn damage_tags(ids: Vec<i32>) -> UpdateTags {
        UpdateTags {
            registries: vec![RegistryTags {
                registry: DAMAGE_TYPE.into(),
                tags: vec![TagEntry {
                    name: HEAT.into(),
                    ids,
                }],
            }],
        }
    }

    /// Builtin carries no registry here: the generation reads only the damage registry the server sent, as with zero mods.
    #[test]
    fn a_valid_sync_stages_a_generation_that_follows_the_servers_registry_order() {
        let heat = Identifier::parse(HEAT).unwrap();
        let mut order = required();
        for reversed in [false, true] {
            if reversed {
                order.reverse();
            }
            let at = order.iter().position(|name| *name == IN_FIRE).unwrap();
            let current = synced(&order);
            let staged = stage_tags(
                &Builtin::default(),
                &current,
                &damage_tags(vec![i32::try_from(at).unwrap()]),
            )
            .unwrap();
            let row = staged.generation.damage_row_of(IN_FIRE).unwrap().0;
            assert_eq!(row as usize, at);
            assert!(
                staged
                    .generation
                    .named(RowRegistry::DAMAGE_TYPE, &heat, row)
            );
            let other = u32::try_from((at + 1) % order.len()).unwrap();
            assert!(
                !staged
                    .generation
                    .named(RowRegistry::DAMAGE_TYPE, &heat, other)
            );
            assert!(current.tags.is_empty(), "staging never edits what is held");
            assert_eq!(
                staged.registries.tag(DAMAGE_TYPE, HEAT),
                Some(&[i32::try_from(at).unwrap()][..])
            );
        }
    }

    #[test]
    fn a_sync_lacking_lazily_looked_up_damage_types_binds() {
        let lazy = [
            "minecraft:spit",
            "minecraft:sulfur_cube_hot",
            "minecraft:wind_charge",
            "minecraft:arrow",
            "minecraft:player_attack",
        ];
        let lacking: Vec<_> = required()
            .into_iter()
            .filter(|name| !lazy.contains(name))
            .collect();
        let held = synced(&lacking);
        let generation = bind_valid_generation(&Builtin::default(), &held).unwrap();
        assert!(generation.damage_row_of("minecraft:spit").is_none());
        assert!(generation.damage_row_of(IN_FIRE).is_some());
    }

    #[test]
    fn a_sync_lacking_an_eager_damage_type_names_it() {
        let lacking: Vec<_> = required()
            .into_iter()
            .filter(|name| *name != "minecraft:generic")
            .collect();
        let error = bind_valid_generation(&Builtin::default(), &synced(&lacking))
            .err()
            .unwrap();
        assert_eq!(
            error,
            "the damage type registry lacks built-in types: minecraft:generic"
        );
    }

    #[test]
    fn a_sync_lacking_a_required_damage_type_is_refused_and_the_held_state_is_unchanged() {
        let lacking: Vec<_> = required()
            .into_iter()
            .filter(|name| *name != IN_FIRE)
            .collect();
        let held = synced(&lacking);
        let error = stage_tags(&Builtin::default(), &held, &damage_tags(vec![0]))
            .err()
            .unwrap();
        assert!(error.contains(IN_FIRE), "{error}");
        assert!(held.tags.is_empty());
        assert_eq!(held.registries[DAMAGE_TYPE].len(), lacking.len());
    }
}
