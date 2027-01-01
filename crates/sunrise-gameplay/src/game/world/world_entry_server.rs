use super::*;
use sunrise_gameplay_common::game::command_registries::CommandRegistriesGameExt1 as _;
use sunrise_gameplay_common::game::{api_values, load_conditions};
use sunrise_items::items::{EntityTypeTags, LoadEntityTags};
use {
    crate::game::server_side::global_loot_modifiers,
    sunrise_gameplay_common::game::native_data_maps_common::DataMaps,
    sunrise_gameplay_common::game::native_data_maps_common::WorldRegistries,
    sunrise_gameplay_common::game::world_entry::next_biome_keys_session,
};

impl crate::game::ServerGame<'_> {
    /// Reload the content tables with the world's packs, as
    /// `/reload` reloads a server's (`ReloadableServerResources`).
    /// Publish tables before function admission, leaving advancement rewards queued
    /// until the reload's new function store is available.
    pub fn install_world_tables(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        prepared: PreparedWorldReload,
    ) {
        assert!(
            self.common.transactions.is_empty(),
            "install_world_tables must run at a settled boundary",
        );
        let PreparedWorldReload {
            structure_spawns,
            tables,
            advancements,
            health,
            parts,
            wire,
            wire_tags,
            datapack_registries,
            datapack_vanilla_values,
            data,
        } = prepared;
        self.server.fns.0.data = data;
        self.close_stonecutters_for_reload(lp);
        lan::sync::forget_server_sources();
        if let Some(tables) = &tables
            && let Some(sources) = &tables.reload_sources
        {
            let overlay = sunrise_world::loot::PackOverlay {
                conditions: &tables.conditions,
                files: &tables.files,
                priority_layers: &tables.priority_layers,
            };
            lan::sync::install_server_sources(
                &self.common.options.resources,
                &self.common.res.core.item_data,
                &overlay,
                sources.clone(),
            );
        }
        self.common.mods.datapack_registries = datapack_registries.map(Arc::new);
        self.common.mods.datapack_vanilla_values = datapack_vanilla_values.map(Arc::new);
        self.common.health_resources = health;
        self.server.world_tables.0 = tables;
        // Publish the paired item and world evaluators before any callbacks.
        self.load_server_loot();
        self.server.data_map_registries = self
            .server
            .world_tables
            .0
            .as_ref()
            .map_or_else(Vec::new, |t| t.data_maps.registries());
        self.install_block_maps();
        self.install_registry_snapshots();
        if let Err(error) = self.install_fluid_interactions() {
            log::error!("Sunrise: {error}");
        }
        self.install_profession_save_snapshots(lp);
        self.install_level_environments();
        self.sync_timeline_registries();
        self.share_mob_maps(lp);
        self.share_biome_keys(lp);
        lp.common.lv.world.pois.clear();
        for (_, home) in self.server.levels.0.iter_home() {
            home.common.world.pois.clear();
        }
        sunrise_sim::datapack_net::serve(self.common.mods.datapack_registries.clone());
        sunrise_sim::data_map_net::serve(
            self.server
                .world_tables
                .0
                .as_ref()
                .map(|t| Arc::new(t.data_maps.synced_snapshot())),
        );
        self.refresh_recipe_property_context();
        self.server.structure_spawns = structure_spawns;
        self.refresh_infiniburn(lp);
        self.install_parts(lp, parts);
        self.common.damage_tag_generation = self.common.damage_tag_generation.wrapping_add(1);
        // Before the players are sent the reloaded data below.
        self.sync_recipe_content(lp);
        // PlayerList.reloadResources: the tags and recipes go to the players
        // and their advancements reload. The synchronized registries (the
        // dialogs, and the commands' ids of them) stay the hub's.
        lan::sync::install_wire_reload(
            &self.common.options.resources,
            &self.common.res.core.item_data,
            &self.pack_files(),
            wire.clone(),
            advancements.clone(),
            wire_tags,
        );
        if self.server.lan.is_some()
            && let Some(sync) = wire
        {
            self.with_advancement_hub(lp, |hub, owners| hub.reload_resources(sync, owners));
        }
        // Clients need UpdateTags before decoding datapack snapshots with holder sets.
        if !self
            .server
            .lan
            .as_ref()
            .is_some_and(|lan| lan.hub.native_reload_pending)
        {
            self.send_datapack_snapshots();
        }
        self.common.adv.tree = advancements;
        self.common.adv.reset_tree();
        self.refresh_attachment_codec_context(lp);
        self.announce_data_bound(
            lp,
            mod_api::TagsUpdateCause::ServerDataLoad { reload: true },
        );
        self.announce_data_maps_updated(lp, mod_api::DataMapsUpdateCause::ServerReload);
    }
    /// Build and publish one server snapshot for this world load or reload.
    pub fn load_server_loot(&mut self) {
        if let Some(tables) = &self.server.world_tables.0 {
            self.common.server_items = Some(tables.items.clone());
            self.copy_loot_enchantment_answers(&tables.loot);
            self.server.server_loot.0.set(Some(tables.loot.clone()));
            global_loot_modifiers::bind_retained(
                &self.server.reload_resources.0,
                &tables.loot_modifier_manager,
            );
            return;
        }
        self.common.server_items = None;
        let overlay = pack_files(&self.server.world_tables.0);
        let native = if mod_api::__private::mods().is_empty() {
            None
        } else {
            match lan::sync::server_data_load(
                &self.common.options.resources,
                &self.common.res.core.item_data,
            ) {
                Ok(context) => Some(context),
                Err(error) => {
                    log::warn!("Sunrise: server loot inventory unavailable: {error}");
                    self.server.server_loot.0.set(None);
                    return;
                }
            }
        };
        let tag_generation = match bind_tag_generation(
            self.items(),
            &self.common.health_resources.damage,
            &self.common.res.behaviours().table,
        ) {
            Ok(generation) => generation,
            Err(error) => {
                log::warn!("Sunrise: server loot tables unavailable: {error}");
                self.server.server_loot.0.set(None);
                return;
            }
        };
        let loot = match sunrise_world::loot::LootData::load_candidate_with_damage(
            &self.common.options.resources,
            &overlay,
            self.common.res.item_defaults(),
            &self.common.health_resources.damage,
            &loot_bound_tags(self.items(), None),
        )
        .and_then(|candidate| {
            candidate.prepare(
                native.as_ref(),
                |_| {},
                &crate::game::loot_facts::generation_sources(&tag_generation, self.items()),
            )
        }) {
            Ok(loot) => Some(Arc::new(loot)),
            Err(error) => {
                log::warn!("Sunrise: server loot tables unavailable: {error}");
                None
            }
        };
        if let Some(loot) = &loot {
            let mut items = self.items().clone();
            items.set_loot_generation(loot.generation_arc());
            self.common.server_items = Some(Arc::new(items));
            self.copy_loot_enchantment_answers(loot);
        }
        self.server.server_loot.0.set(loot);
    }
    /// Fixtures: load an overlay loot table against the live tag generation and bind it on `server_items` and `server_loot`.
    #[cfg(any(test, feature = "test-support"))]
    pub fn install_test_loot_overlay(
        &mut self,
        files: &[(String, Vec<Vec<u8>>)],
    ) -> std::io::Result<Arc<sunrise_world::loot::LootData>> {
        let tags = self
            .server
            .world_tables
            .0
            .as_ref()
            .expect("world tables loaded before install_test_loot_overlay")
            .tag_generation()
            .clone();
        let loot = Arc::new(sunrise_world::loot::LootData::load(
            &self.common.options.resources,
            &sunrise_world::loot::PackOverlay::new(files),
            self.common.res.item_defaults(),
            |_| {},
            &crate::game::loot_facts::generation_sources(&tags, self.items()),
        )?);
        let mut items = self.items().clone();
        items.set_loot_generation(loot.generation_arc());
        self.common.server_items = Some(Arc::new(items));
        self.copy_loot_enchantment_answers(&loot);
        self.server.server_loot.0.set(Some(Arc::clone(&loot)));
        Ok(loot)
    }
    /// A world open's tables, and the first generation of the registries the mods declared.
    pub fn open_world_tables(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        staged: super::condition_reload_state::StagedWorldTables,
    ) -> Result<()> {
        self.common.world_biomes_base = staged
            .tables
            .as_ref()
            .map(|tables| tables.biomes.table.clone());
        self.common.world_biomes = self.common.world_biomes_base.clone();
        self.server.world_tables.0 = staged.tables;
        self.common.health_resources = staged.health;
        self.common.mods.datapack_registries = staged.datapack_registries.map(Arc::new);
        self.common.mods.datapack_vanilla_values = staged.datapack_vanilla_values.map(Arc::new);
        self.server.fns.0.data = staged.data;
        self.common.adv.tree = staged.advancements;
        self.common.adv.reset_tree();
        self.load_server_loot();
        self.server.data_map_registries = self
            .server
            .world_tables
            .0
            .as_ref()
            .map_or_else(Vec::new, |t| t.data_maps.registries());
        self.install_block_maps();
        self.install_registry_snapshots();
        if let Err(error) = self.install_fluid_interactions() {
            let _ = self.finish_player_autosaves(lp, true);
            if let Err(close) = self.finish_close_world_server() {
                log::error!("{close}");
            }
            return Err(error.into());
        }
        self.install_profession_save_snapshots(lp);
        self.install_level_environments();
        self.sync_timeline_registries();
        self.share_mob_maps(lp);
        self.share_biome_keys(lp);
        self.bind_opening_worldgen_session(lp);
        self.sync_test_registry_ids();
        // Publish wire snapshots only after every fallible open step succeeded.
        sunrise_sim::datapack_net::serve(self.common.mods.datapack_registries.clone());
        self.refresh_attachment_codec_context(lp);
        sunrise_sim::data_map_net::serve(
            self.server
                .world_tables
                .0
                .as_ref()
                .map(|t| Arc::new(t.data_maps.synced_snapshot())),
        );
        Ok(())
    }

    /// Bind the opening level's terrain generator to the active server worldgen session ID.
    pub(in crate::game) fn bind_opening_worldgen_session(
        &self,
        lp: &crate::game::server_side::ServerTurn,
    ) {
        if let Some(locator) = lp.common.lv.end.locator() {
            locator.set_worldgen_session(self.server.worldgen_publisher.id());
        }
    }

    /// Publish what gameplay and drawing read of the open world's data-driven registries, from
    /// the tables just opened: the block transformers, the trial spawner configs and the sulfur
    /// cube archetypes, replacing the last world's.
    pub(in crate::game) fn install_registry_snapshots(&self) {
        if let Some(tables) = self.server.world_tables.0.as_ref() {
            self.publish_registry_snapshots(tables);
        }
    }

    /// [`Self::install_registry_snapshots`]'s publication, from `tables`.
    fn publish_registry_snapshots(&self, tables: &WorldTables) {
        self.common
            .res
            .set_transformers(tables.transformers.clone());
        publish_mob_registry_snapshots(&tables.packed_registries, &tables.items.item_tags);
    }

    /// The world's block transformers from `registries`: the block registry binds each
    /// transform's blocks and states, so a name it does not know refuses the load.
    fn block_transformers(
        &self,
        registries: &sunrise_sim::lan::data::PackRegistryDefinitions,
    ) -> std::result::Result<sunrise_sim::block_transform::Transformers, String> {
        sunrise_sim::block_transform::Transformers::build(
            registries
                .validated("minecraft:block_transformer")
                .iter()
                .map(|(id, value)| (id.as_str(), *value)),
            self.common.pack.assets.registry,
        )
    }

    /// For tests that boot a game without opening a world: the registry snapshots a world open
    /// publishes ([`Self::install_registry_snapshots`]), from the resource root's own block
    /// transformers, trial spawner configs and sulfur cube archetypes alone. Each kind is staged
    /// through its world-open codec and published by the same step; no other registry, pack, mod
    /// hook or world file is read.
    #[cfg(any(test, feature = "test-support"))]
    pub fn install_root_registry_snapshots(&self) {
        let items = self.common.res.items();
        let sound_exists = |id: &str| {
            items
                .component_registry
                .ids("minecraft:sound_event")
                .binary_search_by(|sound| sound.as_str().cmp(id))
                .is_ok()
        };
        let registries = sunrise_sim::lan::data::PackRegistryDefinitions::stage_prepared(
            &self.common.options.resources,
            self.common.res.item_defaults(),
            &items.component_registry,
            sound_exists,
            &[
                "minecraft:block_transformer",
                "minecraft:trial_spawner",
                "minecraft:sulfur_cube_archetype",
            ],
        )
        .expect("the resource root's registry files stage");
        let transformers = self
            .block_transformers(&registries)
            .expect("the resource root's block transformers bind")
            .with_extra(Default::default(), Some(&items.block_tags));
        self.common.res.set_transformers(Arc::new(transformers));
        publish_mob_registry_snapshots(&registries, &items.item_tags);
    }

    /// Publishes every level's dimension type overrides and the world's `minecraft:timeline`
    /// table to `Environment::set_level_attributes` so `EnvironmentAttributeSystem` reads
    /// pack timelines for built-in and custom levels alike.
    pub(super) fn install_level_environments(&self) {
        let Some(tables) = self.server.world_tables.0.as_ref() else {
            return;
        };
        let overrides = &tables.biomes.overrides;
        let levels = [
            "minecraft:overworld",
            "minecraft:the_nether",
            "minecraft:the_end",
        ]
        .into_iter()
        .chain(self.server.level_shapes.extra.iter().map(|level| level.id));
        let attributes = levels
            .map(|level| {
                let json = overrides
                    .level_type_json(level)
                    .map_or(serde_json::Value::Null, |(_, json)| json);
                (level.to_owned(), json)
            })
            .collect();
        sunrise_level::environment::Environment::set_level_attributes(
            attributes,
            tables.timelines.clone(),
        );
    }
    /// Reload the content tables with the world's packs, as
    /// `/reload` reloads a server's (`ReloadableServerResources`).
    pub fn prepare_world_reload(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        stack: &sunrise_gameplay_common::game::function_pack_stack::PackStack,
        root: &std::path::Path,
    ) -> Result<PreparedWorldReload> {
        let super::condition_reload_state::StagedWorldTables {
            tables,
            advancements,
            health,
            datapack_registries,
            datapack_vanilla_values,
            data,
            ..
        } = self.stage_world_tables(lp, stack, true, root)?;
        let items = tables.as_ref().map_or_else(
            || self.common.res.shared_items(),
            |tables| tables.items.clone(),
        );
        let parts = self.prepare_parts(&items)?;
        let mut wire_tags = sunrise_sim::lan::data::WorldTags::new(items.clone(), &health.damage);
        if let Some(tables) = &tables {
            wire_tags = wire_tags.with_pack_tags(Arc::clone(&tables.pack_tags));
        }
        let overlay = pack_files(&tables);
        let kept = self
            .server
            .lan
            .as_ref()
            .map(|host| host.hub.lan.shared.sync())
            .or_else(lan::sync::cached_reload_sync);
        let wire = if let Some(kept) = kept {
            let (loot_generation, tags, tag_items) = match tables.as_ref() {
                Some(staged) => (
                    staged.items.loot_generation_arc(),
                    Arc::clone(staged.tag_generation()),
                    Arc::clone(&staged.items),
                ),
                None => match self.server.world_tables.0.as_ref() {
                    Some(installed) => (
                        installed.items.loot_generation_arc(),
                        Arc::clone(installed.tag_generation()),
                        Arc::clone(&installed.items),
                    ),
                    None => return Err("world tables not loaded".to_owned().into()),
                },
            };
            let sources = match tables
                .as_ref()
                .and_then(|tables| tables.reload_sources.clone())
            {
                Some(sources) => sources,
                None => {
                    let sources = lan::sync::prepare_server_sources(
                        root,
                        &self.common.res.core.item_data,
                        &items,
                        &overlay,
                    )?;
                    sources.check()?;
                    sources
                }
            };
            Some(
                lan::sync::prepare_wire_reload(
                    root,
                    &self.common.res.core.item_data,
                    &overlay,
                    &kept,
                    &sources,
                    &loot_generation,
                    &crate::game::loot_facts::generation_sources(&tags, &tag_items),
                    &advancements,
                    &wire_tags,
                )
                .map_err(|error| format!("wire reload: {error}"))?,
            )
        } else {
            None
        };
        overlay.conditions.check_errors()?;
        Ok(PreparedWorldReload {
            advancements,
            structure_spawns: sunrise_sim::mobs::spawn_selection::StructureSpawns::load(root),
            tables,
            health,
            parts,
            wire,
            wire_tags,
            datapack_registries,
            datapack_vanilla_values,
            data,
        })
    }
    #[cfg(any(test, feature = "test-support"))]
    #[inline(always)]
    pub fn resolve_block_paths(&self, lp: &crate::game::server_side::ServerTurn) {
        self.server_resolve_block_paths(lp);
    }
    #[inline(always)]
    pub(in crate::game) fn server_acting_player_uuid(
        &self,
        _lp: &crate::game::server_side::ServerTurn,
    ) -> Option<u128> {
        self.server.players.actor_uuid()
    }
    #[inline(always)]
    pub(in crate::game) fn server_clear_random_tick_sections(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) {
        lp.lv.chunk_ticking.random_tick_sections.clear();
    }
    pub(in crate::game) fn server_resolve_block_paths(
        &self,
        lp: &crate::game::server_side::ServerTurn,
    ) {
        use mod_api::{HookId, PathComputationType};
        use sunrise_sim::mobs::data::PartAnswers;
        let data = self.common.res.mob_data();
        let pathfindable =
            Self::resolve_per_state(HookId::IsPathfindable, data.states.len(), |state| {
                PathComputationType::ALL
                    .into_iter()
                    .filter(|&kind| {
                        let mut pathfindable = data.block_pathfindable(state, kind);
                        self.native_is_pathfindable(lp, state, kind, &mut pathfindable);
                        pathfindable
                    })
                    .fold(0, |bits, kind| bits | PartAnswers::pathfindable_bit(kind))
            });
        data.resolve_parts(
            self.common.res.facts(),
            &PartAnswers {
                pathfindable: pathfindable.as_deref(),
            },
        );
    }
    #[inline(always)]
    pub(in crate::game) fn server_tags_ready(&self) -> bool {
        self.server.session.0.locked()
    }
    #[inline(always)]
    pub(in crate::game) fn server_world_tables(&self) -> Option<&WorldTables> {
        self.server.world_tables.0.as_ref()
    }
    /// Load the world's data packs' content tables (`None`: the world has no
    /// packs, and `Resources.rest` stays in use). This re-reads the tables,
    /// so it runs once per world open and on `/reload`.
    pub fn stage_world_tables(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        stack: &sunrise_gameplay_common::game::function_pack_stack::PackStack,
        reload: bool,
        root: &std::path::Path,
    ) -> Result<super::condition_reload_state::StagedWorldTables> {
        // The ask of this load, both here and on `/reload`: a native mod
        // recomputes the pack files it contributes every time.
        let mut contributed = Vec::new();
        self.native_data_pack_files(lp, &mut contributed);
        let modifier_files = global_loot_modifiers::contributed(&contributed);
        let data = Arc::new(
            stack.data_packs(
                contributed
                    .into_iter()
                    .filter(|(key, _)| !key.starts_with("loot_modifiers/"))
                    .collect(),
            ),
        );
        let functions::OverlayFiles {
            files,
            read_errors,
            priority_layers,
        } = functions::overlay_files(&data);
        let inventory = sunrise_mod_package::enabled::EnabledMods::read(root)?;
        let base_conditions = load_conditions::conditions_for_mods(&self.common.mods, &inventory);
        // Tag files are not conditional. Collect the candidate's static holders
        // and pending tags before registry codecs can inspect them.
        let tag_files = sunrise_world::loot::PackOverlay::new(&files);
        let mut items = Items::load_registry(
            root,
            self.common.pack.assets.registry,
            self.common.res.facts(),
            &tag_files,
            self.common.res.item_defaults(),
            if reload {
                LoadEntityTags::Reload(&self.items().entity_type_tags)
            } else {
                LoadEntityTags::Frozen(self.common.res.items().entity_type_tags.ids())
            },
        )?;
        if reload {
            items.retain_unbound_tags(self.items());
        }
        class_tags::install(&mut items, self.common.res.facts());
        use sunrise_sim::lan::data::{
            BIOME_REGISTRY, REGISTRY_KINDS, SyncData, bind_static_layer, is_dynamic_registry,
        };
        let static_layer = bind_static_layer(root, &tag_files, items.bound_tags())?;
        let mut view = load_conditions::RegistryView {
            ids: static_layer.ids,
            tags: static_layer.prebound_tags,
        };
        view.ids.insert(
            "minecraft:item".into(),
            items.items.keys().map(ToString::to_string).collect(),
        );
        view.ids.insert(
            "minecraft:block".into(),
            self.common
                .res
                .facts()
                .states
                .iter()
                .map(|state| state.name.to_string())
                .collect(),
        );
        view.ids.insert(
            EntityTypeTags::REGISTRY.into(),
            items.entity_type_tags.ids().iter().cloned().collect(),
        );
        let mut pack_tags = sunrise_sim::lan::data::PackTags::new();
        let mut banner_tags = std::collections::BTreeMap::new(); // LOOKUP
        let gameplay_tags = WorldTables::PACK_TAG_REGISTRIES
            .into_iter()
            .chain(sunrise_sim::neoforge_mob_maps::MAPS.map(|definition| definition.directory))
            .filter(|directory| !matches!(*directory, "item" | "entity_type" | "damage_type"))
            .collect::<std::collections::BTreeSet<_>>();
        let mut timeline_tags = std::collections::BTreeMap::new(); // LOOKUP
        let mut record_bound_tags =
            |registry: &str,
             tags: std::collections::BTreeMap<String, Vec<String>>, // LOOKUP
             view: &mut load_conditions::RegistryView| {
                if registry == "minecraft:timeline" {
                    timeline_tags = tags.clone();
                }
                view.tags.insert(
                    registry.to_owned(),
                    tags.iter() // ORDER-FREE: sorted keys
                        .map(|(tag, members)| (tag.clone(), !members.is_empty()))
                        .collect(),
                );
                if registry == "minecraft:banner_pattern" {
                    banner_tags.clone_from(&tags);
                }
                if let Some(directory) = registry
                    .strip_prefix("minecraft:")
                    .and_then(|name| gameplay_tags.get(name))
                {
                    pack_tags.insert(
                        (*directory).to_owned(),
                        tags.into_iter() // ORDER-FREE: collected into keyed map
                            .map(|(tag, members)| (tag, members.into_iter().collect()))
                            .collect(),
                    );
                } else if !registry.starts_with("minecraft:") {
                    pack_tags.insert(
                        registry.to_owned(),
                        tags.into_iter() // ORDER-FREE: collected into keyed map
                            .map(|(tag, members)| (tag, members.into_iter().collect()))
                            .collect(),
                    );
                }
            };
        // ORDER-FREE: keyed inserts only
        for (registry, tags) in static_layer.tags {
            record_bound_tags(&registry, tags, &mut view);
        }
        let mut bind_tags = |registry: &str,
                             view: &mut load_conditions::RegistryView|
         -> Result<()> {
            let ids = view.ids.get(registry);
            let tags =
                sunrise_sim::lan::data::registry_tag_bindings(root, &tag_files, registry, |id| {
                    ids.is_some_and(|ids| ids.contains(id))
                })?;
            record_bound_tags(registry, tags, view);
            Ok(())
        };
        // WORLD_REGISTRIES codecs see static holders (not their own pending entries)
        // and NeoForge's ResourceManagerRegistryLoadTask uses VANILLA_SET.
        let frozen = self.server.world_tables.0.as_ref().filter(|_| reload);
        view.ids
            .retain(|registry, _| !is_dynamic_registry(registry));
        view.tags
            .retain(|registry, _| !is_dynamic_registry(registry));
        let registry_base = base_conditions.with_features(["minecraft:vanilla"]);
        let registry_conditions = view.conditions(&registry_base);
        let registry_overlay = sunrise_world::loot::PackOverlay {
            conditions: &registry_conditions,
            files: &files,
            priority_layers: &priority_layers,
        };
        let base = if reload {
            &self.common.health_resources
        } else {
            &self.common.res.motion().health
        };
        let health = base.with_packs(root, &registry_overlay, reload)?;
        let (packed_registry_definitions, packed_admission) = if let Some(tables) = frozen {
            (tables.packed_registries.clone(), Ok(()))
        } else {
            let (packed, admission) = SyncData::stage_registry_definitions(
                root,
                self.common.res.item_defaults(),
                &registry_overlay,
                &read_errors,
                &items.component_registry,
                |id| {
                    items
                        .component_registry
                        .ids("minecraft:sound_event")
                        .binary_search_by(|sound| sound.as_str().cmp(id))
                        .is_ok()
                },
            );
            (Arc::new(packed), admission)
        };
        let variants = frozen
            .map(|tables| tables.variants.clone())
            .unwrap_or_else(|| Arc::new(packed_registry_definitions.variant_tables()));
        let biomes = if let Some(tables) = frozen {
            tables.biomes.clone()
        } else {
            Arc::new(condition_reload_state::WorldBiomeRegistry::load(
                self.common.res.biomes(),
                root,
                self.common.pack.assets.registry,
                stack,
                &data,
                &registry_overlay,
                &read_errors,
            )?)
        };
        let frozen_tests = frozen.map(|tables| {
            (
                tables.test_environments.clone(),
                tables.test_instances.clone(),
            )
        });
        view.ids.insert(
            BIOME_REGISTRY.into(),
            biomes
                .table
                .registered_keys()
                .iter()
                .map(ToString::to_string)
                .collect(),
        );
        for (registry, id, admitted) in packed_registry_definitions.entries() {
            let ids = view.ids.entry(registry.to_owned()).or_default();
            if admitted {
                ids.insert(id);
            } else {
                ids.remove(&id);
            }
        }
        view.ids.insert(
            "minecraft:damage_type".into(),
            health
                .damage
                .entries()
                .map(|(_, definition)| definition.name.clone())
                .collect(),
        );
        for registry in REGISTRY_KINDS
            .iter()
            .map(|table| table.key)
            .chain([BIOME_REGISTRY])
        {
            bind_tags(registry, &mut view)?;
        }
        // Painting.create's candidates: the world's painting_variant registry (the
        // root's variants under the packs' winners) and `#minecraft:placeable` over it.
        let painting_variants = {
            let all = packed_registry_definitions.painting_variants(
                sunrise_gameplay_common::painting_variants::PaintingVariants::load(root).all,
            );
            let mut tags = sunrise_sim::lan::data::registry_tag_bindings(
                root,
                &tag_files,
                "minecraft:painting_variant",
                |id| all.iter().any(|variant| &*variant.id == id),
            )?;
            let placeable = tags
                .remove("minecraft:placeable")
                .unwrap_or_default()
                .into_iter()
                .map(Arc::from)
                .collect();
            sunrise_gameplay_common::painting_variants::PaintingVariants { all, placeable }
        };
        // WORLD_REGISTRIES owns the structures; its raw definitions are not holders.
        // First open uses the same cached data as live features. Reload binds new tags
        // to the frozen owner, just as TagLoader does before server resource reload.
        let generator = if reload {
            self.registry_generator_data(lp)
        } else {
            // This bundle can be unavailable independently of the resource tables.
            // Terrain preparation owns the existing diagnostics for it.
            sunrise_sim::vanillagen::shared_data_from(
                &root.join("worldgen"),
                &biomes.overrides,
                self.common.pack.assets.registry,
                stack.content.source(),
            )
            .ok()
        };
        // The items' structure tags bind against these holders too (`bind_world_registry_tags`).
        let mut structure_holders = None;
        if let Some(generator) = generator {
            const STRUCTURES: &str = "minecraft:worldgen/structure";
            let mut holders = std::collections::BTreeSet::new(); // LOOKUP
            if generator
                .visit_registry_ids(STRUCTURES, &mut |id| {
                    holders.insert(id.to_owned());
                    std::ops::ControlFlow::Continue(())
                })
                .is_some()
            {
                view.ids.insert(STRUCTURES.to_owned(), holders.clone());
                structure_holders = Some(holders);
                bind_tags(STRUCTURES, &mut view)?;
            }
            // Placed features are holders too: the decoded ones (the codecs live generation
            // places with, not the source files) and their tags, for a downstream
            // `neoforge:registered` or `neoforge:tag_empty`. Reload keeps the frozen owner's.
            const PLACED: &str = "minecraft:worldgen/placed_feature";
            let live = if reload {
                self.common.res.behaviours().live_features()
            } else {
                sunrise_world::worldgen::live::LiveFeatures::new(&generator)
                    .ok()
                    .flatten()
                    .map(Arc::new)
            };
            if let Some(ids) = live
                .as_ref()
                .and_then(|features| features.registry_ids(PLACED))
            {
                view.ids.insert(PLACED.to_owned(), ids.clone());
                bind_tags(PLACED, &mut view)?;
            }
        }
        let damage_tags: HashMap<String, indexmap::IndexSet<String>> = health
            .damage
            .tags()
            .map(|tag| {
                (
                    tag.to_owned(),
                    health.damage.tag_members(tag).map(str::to_owned).collect(),
                )
            })
            .collect();
        view.tags.insert(
            "minecraft:damage_type".into(),
            damage_tags
                .iter()
                .map(|(tag, members)| (tag.clone(), !members.is_empty()))
                .collect(),
        );
        pack_tags.insert("damage_type".to_owned(), damage_tags);
        if !view.tags.contains_key("minecraft:villager_trade")
            && let Ok(tags) = sunrise_items::items::load_tags(root, "villager_trade", &tag_files)
        {
            view.tags.insert(
                "minecraft:villager_trade".to_owned(),
                tags.into_iter() // ORDER-FREE: collected into keyed map
                    .map(|(tag, members)| (tag, !members.is_empty()))
                    .collect(),
            );
        }

        let datapack_candidate = self.common.stage_datapack_registries(
            stack,
            root,
            &registry_overlay,
            &mut view,
            &load_conditions::VanillaValueInputs {
                items: &items,
                tag_files: &tag_files,
                biomes: &biomes.table,
            },
        );
        // The downstream reload listeners see every completed producer and the
        // world's flags, not the codec's vanilla flags or a previous generation.
        let conditions = view
            .conditions(&registry_base.with_features(stack.features.iter().map(String::as_str)));
        let overlay = sunrise_world::loot::PackOverlay {
            conditions: &conditions,
            files: &files,
            priority_layers: &priority_layers,
        };
        // RegistryDataLoader.RELOADABLE_REGISTRIES: providers are staged and
        // published with the other reloadable data, including on /reload.
        let providers = Providers::load_with(root, &overlay);
        // Visit independently readable registries before consuming any result.
        // One rejected winner must not hide the other entries' diagnostics.
        // `install_items` below has not run yet, so this candidate's own enchantment tags
        // are still unbound: bind them here against the admitted entries (mods' included),
        // as `bind_world_registry_tags` does for `items` afterwards.
        let enchantment_tags =
            bind_loot_enchantment_tags(root, &tag_files, packed_registry_definitions.entries());
        let loot_tags = loot_bound_tags(&items, enchantment_tags.as_ref().ok());
        let loot = sunrise_world::loot::LootData::load_candidate_with_damage(
            root,
            &overlay,
            self.common.res.core.item_data.defaults(),
            &health.damage,
            &loot_tags,
        );
        let install_items_result = packed_registry_definitions.install_items(
            &mut items,
            root,
            &overlay,
            self.common.res.item_defaults(),
        );
        // Refused with the other registry errors.
        let transformers = self.block_transformers(&packed_registry_definitions);
        // Item damage predicates use the same frozen registry as player hurt.
        Arc::make_mut(&mut items.enchantments).bind_damage_catalog(&health.damage);
        items.bind_component_damage_catalog(&health.damage);
        if let Ok(loot) = &loot {
            items.component_defaults = loot.component_defaults().clone();
        }
        // The recipe tables, the stations and the recipe book read one folder:
        // hold its files so it is read once.
        let _recipe_files = sunrise_world::json_folder::read(&root.join("data/minecraft/recipe"));
        let sources = if reload {
            lan::sync::prepare_server_sources(
                root,
                &self.common.res.core.item_data,
                &items,
                &overlay,
            )
        } else {
            lan::sync::load_sources(
                root,
                &self.common.res.core.item_data,
                &items,
                self.common.options.execution_role.data_load_origin(),
                &overlay,
            )
        };
        let loot = loot.and_then(|candidate| {
            let context = lan::sync::server_data_load(root, &self.common.res.core.item_data)?;
            Ok((candidate, context))
        });
        // A rejected early registry must not hide independent late load errors.
        // No table is installed, even if another owning loader succeeded.
        let errors = [
            packed_admission.err(),
            providers.as_ref().err().cloned(),
            install_items_result.err().map(|error| error.to_string()),
            enchantment_tags.as_ref().err().map(ToString::to_string),
            transformers.as_ref().err().cloned(),
            conditions.check_errors().err(),
            loot.as_ref().err().map(ToString::to_string),
            datapack_candidate.as_ref().err().cloned(),
            sources.as_ref().err().map(ToString::to_string),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>();
        if !errors.is_empty() {
            return Err(errors.join("\n").into());
        }
        let providers = providers?;
        // Bind the world-owned registries' ordered tags against the admitted entries
        // (including datapack and mod biomes, enchantments, structures, and world clocks).
        sunrise_gameplay_common::game::world_entry::bind_world_registry_tags(
            &mut items,
            root,
            &tag_files,
            &overlay,
            &biomes.table,
            structure_holders.as_ref(),
        )?;
        if reload {
            items.retain_unbound_tags(self.items());
        }
        let transformers = transformers?;
        let sources = sources?;
        let (candidate, context) = loot?;
        let tag_generation = Arc::new(bind_tag_generation(
            &items,
            &health.damage,
            &self.common.res.behaviours().table,
        )?);
        let predicates = Arc::clone(candidate.predicates());
        let mut loot = candidate.prepare(
            (!mod_api::__private::mods().is_empty()).then_some(&context),
            |named| providers.insert_into(named),
            &crate::game::loot_facts::generation_sources(&tag_generation, &items),
        )?;
        let advancements = Arc::new(sunrise_sim::advancements::Tree::load_with_predicates(
            &root.join("data"),
            &overlay,
            &predicates,
            loot.generation_arc(),
            &crate::game::loot_facts::generation_sources(&tag_generation, &items),
        ));
        if !advancements.refused.is_empty() {
            return Err(advancements.refused.join("\n").into());
        }
        let recipes = Recipes::from_resolved(root, &items, &overlay, &sources)?;
        let mut stations = sunrise_sim::stations::StationData::from_sources(
            root,
            &items,
            &overlay,
            sunrise_sim::banner::Banners::stage(
                root,
                self.common.res.item_defaults(),
                &packed_registry_definitions,
                banner_tags,
            ),
            (&sources, &recipes),
        )?;
        self.prepare_professions(root, &items, &overlay, &mut stations)?;
        // Vanilla reads tags of these registries too: `LootTable.LIST_CODEC` (advancement
        // rewards, the loot table trigger) and `Recipe.LIST_CODEC` (the recipe triggers).
        // Bind them before `WorldRegistries` / `DataMaps::load` so data maps on `loot_table`
        // or `recipe` see their tags too.
        pack_tags.insert(
            "loot_table".to_owned(),
            loot.registry_tags("loot_table")
                .into_iter()
                .flatten()
                .map(|(tag, members)| (tag.clone(), members.iter().cloned().collect()))
                .collect(),
        );
        pack_tags.insert(
            "recipe".to_owned(),
            sunrise_world::tag_layers::load(root, "recipe", &overlay, |id| {
                stations.recipe_index.contains(id)
            })?
            .into_iter()
            .map(|(tag, members)| (tag, members.into_iter().collect()))
            .collect(),
        );
        // Use the same candidate's IDs and bound tags for data map targets.
        let (datapack_registries, datapack_vanilla_values) = match datapack_candidate? {
            Some((candidate, values)) => (
                Some(mod_api::DatapackRegistrySet::from_candidate(candidate)),
                values,
            ),
            None => (None, None),
        };
        let datapack_set = datapack_registries.as_ref();
        let registries = WorldRegistries::new([], datapack_set, &items, root, &overlay)
            .with_candidate(&view, &pack_tags)
            .with_biome_keys(biomes.table.registered_keys());
        let causes_suffocation = items
            .block_tags
            .get("minecraft:causes_suffocation")
            .into_iter()
            .flatten()
            .cloned()
            .collect();
        let suffocation = sunrise_sim::mobs::suffocation::bind(
            self.common.res.core.collision.clone(),
            &causes_suffocation,
        )?;
        // Items already decoded the root's command export. Block-state-only
        // command metadata is not the registry universe, and professions and
        // biomes belong to the live world candidate rather than that export.
        for registry in ["minecraft:sound_event", "minecraft:game_event"] {
            if items.component_registry.ids(registry).is_empty() {
                return Err(format!(
                    "builtin data maps require {registry} in command-registries.json"
                )
                .into());
            }
        }
        let builtin =
            neoforge_mob_maps::load(
                &overlay,
                |directory| match directory {
                    "item" => Some(&items.item_tags as &dyn neoforge_mob_maps::TagMembers),
                    "entity_type" => Some(items.entity_type_tags.members().as_ref()
                        as &dyn neoforge_mob_maps::TagMembers),
                    _ => pack_tags
                        .get(directory)
                        .map(|tags| tags as &dyn neoforge_mob_maps::TagMembers),
                },
                |registry, id| match registry {
                    "minecraft:item" => items.items.contains_key(id),
                    "minecraft:villager_profession" => stations.professions.resolve(id).is_some(),
                    "minecraft:worldgen/biome" => biomes.table.contains(id),
                    EntityTypeTags::REGISTRY => items
                        .entity_type_tags
                        .ids()
                        .binary_search_by(|known| known.as_str().cmp(id))
                        .is_ok(),
                    _ => items
                        .component_registry
                        .ids(registry)
                        .binary_search_by(|known| known.as_str().cmp(id))
                        .is_ok(),
                },
            )?;
        // The timeline tags the raid code reads bind from this world's packs too.
        let gameplay = Arc::new(sunrise_sim::patrol::GameplayAttributes::load(
            root, &overlay,
        )?);
        let table = &self.common.res.behaviours().table;
        let block_id = |block: &str| table.block_by_name(block).map(|id| u32::from(id.0));
        let block_maps =
            crate::game::server_side::neoforge_block_maps::load(&overlay, &registries, block_id);
        let named_providers: HashMap<String, &serde_json::Value> = packed_registry_definitions
            .validated("minecraft:worldgen/block_state_provider")
            .into_iter()
            .collect();
        let sound_exists = |id: &str| {
            items
                .component_registry
                .ids("minecraft:sound_event")
                .binary_search_by(|sound| sound.as_str().cmp(id))
                .is_ok()
        };
        let transform_maps = neoforge_block_maps::load_transform_maps(
            &overlay,
            &registries,
            self.common.pack.assets.registry,
            Some(&items.block_tags),
            block_maps.as_deref(),
            &|id| named_providers.get(id).copied(),
            &sound_exists,
        );
        let transformers = Arc::new(
            transformers.with_extra(transform_maps.extra_transformers, Some(&items.block_tags)),
        );
        let data_maps = DataMaps::load(
            mod_api::__private::installed_data_maps(),
            &overlay,
            &registries,
        )
        .with_builtins(builtin)
        .with_block_maps(block_maps.as_deref())
        .with_transform_maps(transform_maps.values)
        .with_biome_keys(mod_api::__private::BiomeKeys::new(
            next_biome_keys_session(),
            biomes.table.registered_keys().iter().cloned(),
        ));
        drop(registries);
        // `HolderSetCodec.lookupTag`: an advancement naming a tag that is not bound is refused.
        let unbound = advancements.unbound_tags(|registry, tag| {
            pack_tags
                .get(registry)
                .is_some_and(|tags| tags.contains_key(tag))
        });
        if !unbound.is_empty() {
            return Err(unbound.join("\n").into());
        }
        // Check again after `StationData::from_sources` (`Trades::load`) and other late
        // condition readers, before live state (`resolve_enchantment_registry`) changes.
        conditions.check_errors()?;
        // The API's key order is live state as well: do not change it for a
        // candidate refused by the condition readers.
        api_values::resolve_enchantment_registry(&items)?;
        let serializers = self
            .common
            .mods
            .loot_modifier_serializers
            .get_or_init(global_loot_modifiers::Serializers::capture);
        let (modifiers, loot_modifier_manager) = serializers.prepare(
            global_loot_modifiers::files(root, stack, modifier_files),
            &conditions,
            &context,
            &loot,
            &crate::game::loot_facts::generation_sources(&tag_generation, &items),
        )?;
        loot.set_global_modifiers(modifiers);
        items.set_loot_generation(loot.generation_arc());
        let loot = Arc::new(loot);
        let (test_environments, test_instances) = if let Some(tables) = frozen_tests {
            tables
        } else {
            let mut functions = mod_api::GameTestFunctions::default();
            self.native_register_game_tests(lp, &mut functions);
            sunrise_gameplay_common::game::test_registry_tables::build_game_test_tables(
                &packed_registry_definitions,
                &functions,
            )
        };
        Ok(super::condition_reload_state::StagedWorldTables {
            tables: Some(WorldTables {
                conditions,
                suffocation,
                files,
                priority_layers,
                items: Arc::new(items),
                timelines: sunrise_level::environment::TimelineTable {
                    timelines: packed_registry_definitions.timelines(),
                    tags: timeline_tags,
                },
                packed_registries: packed_registry_definitions,
                painting_variants,
                transformers,
                variants,
                providers,
                biomes,
                loot,
                loot_modifier_manager,
                recipes,
                stations,
                reload_sources: reload.then_some(sources),
                data_maps,
                block_maps,
                pack_tags: Arc::new(pack_tags),
                gameplay,
                test_environments,
                test_instances,
                tag_generation,
            }),
            advancements,
            health,
            datapack_registries,
            datapack_vanilla_values,
            data,
        })
    }

    /// Sends each joined Sunrise client the snapshot of the set just published, built from the
    /// offer owned by its connection. A refused replacement ends that connection with its reason.
    pub(in crate::game) fn send_datapack_snapshots(&mut self) {
        let Some(host) = self.server.lan.as_ref() else {
            return;
        };
        for guest in host
            .hub
            .guests
            .iter()
            .filter(|g| g.placed && g.participates_online() && g.brand == "sunrise")
        {
            sunrise_sim::datapack_net::reload_connection(&guest.sender);
        }
    }

    /// Close guest stonecutter windows before publishing a reloaded recipe generation.
    pub(in crate::game) fn close_stonecutters_for_reload(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) {
        let Some(host) = self.server.lan.as_ref() else {
            return;
        };
        let open: Vec<_> =
            host.hub
                .guests
                .iter()
                .filter(|guest| {
                    self.guest_menus(lp, guest.conn).is_some_and(|menus| {
                        menus.station.as_ref().is_some_and(|menu| {
                            menu.kind == super::stations_common::Kind::Stonecutter
                        })
                    })
                })
                .map(|guest| guest.conn)
                .collect();
        for conn in open {
            self.guest_close_menus_and_tell(lp, conn);
        }
    }
}

use sunrise_gameplay_common::game::native_data_bound::NativeDataBoundGameExt1 as _;

use sunrise_gameplay_common::game::primary_items::PrimaryItemsGameExt1 as _;

/// This load's tag generation, rows in each registry's synced order, refused when a built-in damage type has no row.
pub(in crate::game) fn bind_tag_generation(
    items: &Items,
    damage: &sunrise_world::damage_source::Catalog,
    blocks: &sunrise_world::level::StateTable,
) -> Result<sunrise_game_data::tags::TagGeneration> {
    use sunrise_game_data::tags::{TagGeneration, TagSources};
    use sunrise_world::rows::RowRegistry;
    let damage_ids: Vec<&str> = damage.entries().map(|(_, d)| d.name.as_str()).collect();
    let item_ids: Vec<&str> = items.registry_order.iter().map(|id| &**id).collect();
    let block_ids: Vec<&str> = (0..blocks.block_count())
        .map(|block| {
            &*blocks
                .info(sunrise_world::level::BlockId(block as u16))
                .name
        })
        .collect();
    let sources = TagSources {
        entity_type: items.entity_type_tags.registry_source(),
        damage_type: registry_source(
            &damage_ids,
            damage
                .tags()
                .map(|tag| (tag, damage.tag_members(tag).collect())),
        )?,
        block: registry_source(&block_ids, sets(&items.block_tags))?,
        item: registry_source(&item_ids, sets(&items.item_tags))?,
        entity_keys: TagSources::registered_entity_keys(),
    };
    let entity_ids = sources.entity_keys.iter().map(|(_, id)| id.as_str());
    let rows = ordered(RowRegistry::ENTITY_TYPE, entity_ids)
        .chain(ordered(
            RowRegistry::DAMAGE_TYPE,
            damage_ids.iter().copied(),
        ))
        .chain(ordered(RowRegistry::BLOCK, block_ids.iter().copied()))
        .chain(ordered(RowRegistry::ITEM, item_ids.iter().copied()));
    let generation = TagGeneration::bind_with_rows(rows, &sources);
    sunrise_sim::mobs::DamageKind::require_rows(&generation).map_err(|error| error.to_string())?;
    Ok(generation)
}

/// The tag tables a loot load binds against: the items' own, plus the enchantment tags once
/// they are bound (a mod's enchantments sit in them; the loader's file scan cannot see them).
pub(super) fn loot_bound_tags<'a>(
    items: &'a Items,
    enchantment_override: Option<&'a sunrise_world::loot::RegistryTags>,
) -> Vec<(&'static str, &'a sunrise_world::loot::RegistryTags)> {
    let mut tags = items.ordered_tags().to_vec();
    if let Some(enchantments) = enchantment_override {
        tags.push(("enchantment", enchantments));
    } else if items.tags_loaded(sunrise_items::items::TagRegistry::Enchantment) {
        tags.push(("enchantment", &items.enchantment_tag_order));
    }
    tags
}

/// Bind the `enchantment` tag stack against the registry entries a load admits, mods' included.
/// A reload runs the loot loader before `install_items`, so its items hold no such tags yet.
pub(super) fn bind_loot_enchantment_tags(
    root: &std::path::Path,
    tag_files: &sunrise_world::loot::PackOverlay<'_>,
    entries: impl IntoIterator<Item = (&'static str, String, bool)>,
) -> std::io::Result<sunrise_world::loot::RegistryTags> {
    // LOOKUP
    let admitted: sunrise_core::fast_hash::FxHashSet<String> = entries
        .into_iter()
        .filter(|(registry, _, admitted)| *admitted && *registry == "minecraft:enchantment")
        .map(|(_, id, _)| id)
        .collect();
    sunrise_world::tag_layers::load(root, "enchantment", tag_files, |id| admitted.contains(id))
}

/// Each tag's members, as `registry_source` reads them.
fn sets<'a, M: IntoIterator<Item = &'a String>>(
    tags: impl IntoIterator<Item = (&'a String, M)>,
) -> Vec<(&'a str, Vec<&'a str>)> {
    // ORDER-FREE: `TagGeneration::bind` finds each tag by name.
    tags.into_iter()
        .map(|(tag, members)| {
            (
                tag.as_str(),
                members.into_iter().map(String::as_str).collect(),
            )
        })
        .collect()
}

/// Each id's row is its position in `ids`.
fn ordered<'a>(
    registry: sunrise_world::rows::RowRegistry,
    ids: impl IntoIterator<Item = &'a str>,
) -> impl Iterator<Item = (sunrise_world::rows::RowRegistry, &'a str, u32)> {
    ids.into_iter()
        .enumerate()
        .map(move |(row, id)| (registry, id, row as u32))
}

/// One registry as `TagGeneration::bind` reads it; an id that does not parse refuses the load.
fn registry_source<'a>(
    ids: &[&'a str],
    tags: impl IntoIterator<Item = (&'a str, Vec<&'a str>)>,
) -> std::result::Result<sunrise_game_data::tags::RegistrySource, String> {
    use sunrise_core::identifier::Identifier;
    let parse =
        |id: &str| Identifier::parse(id).map_err(|error| format!("tag generation: {id}: {error}"));
    let parse_all = |ids: &[&str]| {
        ids.iter()
            .map(|id| parse(id))
            .collect::<std::result::Result<Vec<_>, _>>()
    };
    let tags = tags
        .into_iter()
        .map(|(tag, members)| Ok((parse(tag)?, parse_all(&members)?)))
        .collect::<std::result::Result<_, String>>()?;
    Ok(sunrise_game_data::tags::RegistrySource {
        ids: parse_all(ids)?,
        tags,
    })
}

/// The trial spawner configs and the sulfur cube archetypes of `registries`, published as the
/// world's tables (each replaces the last); the archetypes take their items from `item_tags`.
fn publish_mob_registry_snapshots(
    registries: &sunrise_sim::lan::data::PackRegistryDefinitions,
    item_tags: &std::collections::HashMap<String, std::collections::HashSet<String>>,
) {
    use sunrise_sim::mobs::{sulfur_cube, trial_spawner};
    trial_spawner::install(
        registries
            .validated("minecraft:trial_spawner")
            .into_iter()
            .filter_map(|(id, value)| {
                let config = <trial_spawner::TrialConfig as trial_spawner::TrialConfigExt>::decode(
                    &sunrise_game_data::scoreboard::json_to_tag(value),
                )?;
                Some((id, config))
            })
            .collect(),
    );
    sulfur_cube::install(sulfur_cube::build(
        &registries.validated("minecraft:sulfur_cube_archetype"),
        item_tags,
    ));
}

#[cfg(test)]
#[path = "world_entry_loot_tags_tests.rs"]
mod world_entry_loot_tags_tests;
