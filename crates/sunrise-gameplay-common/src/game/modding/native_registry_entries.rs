//! `RegistryAccess.lookup` and `HolderLookup.listElements` on the current side's actual tables.
use crate::game::side_ops::modapi_modding::{FunctionRegistry, SideOps as ModdingSideOps};
use mod_api::{DatapackEntry, DatapackReadError, RegistryEntry, RegistryReadError};
use std::{
    collections::BTreeMap,
    ops::ControlFlow,
    path::PathBuf,
    sync::{Arc, OnceLock},
};
use sunrise_command::args::normalized;
use sunrise_core::identifier::Identifier;
use sunrise_mod_runtime::attachments::SharedCodecContext;
use sunrise_protocol::registry::{Builtin, Dynamic};
use sunrise_sim::lan::data::SyncData;
use sunrise_world::loot::bind::{GenerationSources, LootGeneration};

pub enum LocalRegistry<'a> {
    Enchantments(&'a sunrise_items::enchant::Enchantments),
    Advancements(&'a sunrise_sim::advancements::Tree),
    Rules(&'a sunrise_game_data::gamerules::RuleRegistry),
    Json(&'a BTreeMap<String, serde_json::Value>),
    Loot(&'a sunrise_items::items::Items),
    Recipes(&'a sunrise_sim::crafting::Recipes),
    Professions(&'a sunrise_sim::mobs::villager::ResolvedProfessions),
}
impl LocalRegistry<'_> {
    fn contains(&self, id: &str) -> bool {
        match self {
            Self::Enchantments(table) => table.get(id).is_some(),
            Self::Rules(table) => table.position(id).is_some(),
            Self::Advancements(table) => table.by_id.contains_key(id),
            Self::Json(table) => table.contains_key(id),
            Self::Loot(table) => table.has_loot_table(id),
            Self::Professions(table) => table.registry_contains(id),
            Self::Recipes(table) => table.registry_contains(id),
        }
    }
    fn visit_ids(&self, visit: &mut dyn FnMut(&str) -> ControlFlow<()>) -> ControlFlow<()> {
        match self {
            Self::Enchantments(table) => table.registry_ids().try_for_each(visit),
            Self::Advancements(table) => table.by_id.keys().map(String::as_str).try_for_each(visit),
            Self::Rules(table) => table.registry_ids().try_for_each(visit),
            Self::Json(table) => table.keys().map(String::as_str).try_for_each(visit),
            Self::Loot(table) => table.loot_table_ids().try_for_each(visit),
            Self::Professions(table) => table.registry_ids().try_for_each(visit),
            Self::Recipes(table) => table.registry_ids().try_for_each(visit),
        }
    }
}

impl crate::game::CommonGame<'_> {
    pub(super) fn registry_generator_data(
        &self,
        lp: &crate::game::CommonTurn,
    ) -> Option<Arc<sunrise_world::worldgen::generator::GeneratorData>> {
        lp.lv
            .end
            .locator()
            .map(|terrain| Arc::clone(terrain.generator_data()))
            .or_else(|| {
                self.res
                    .behaviours()
                    .live_features()
                    .map(|features| Arc::clone(features.data()))
            })
    }
}

pub trait NativeRegistryReads<'g>: crate::game::SideGame<'g> {
    /// The same published provider definitions that `/compute` evaluates.
    fn context_registry<'__loan>(
        &'__loan self,
        registry: &str,
    ) -> Option<&'__loan BTreeMap<String, serde_json::Value>>
    where
        'g: '__loan,
    {
        self.active_providers().registry(registry)
    }

    fn local_registry<'__loan>(&'__loan self, registry: &str) -> Option<LocalRegistry<'__loan>>
    where
        'g: '__loan,
    {
        Some(match registry {
            "minecraft:enchantment" => {
                LocalRegistry::Enchantments(self.active_enchantment_definitions())
            }
            "minecraft:advancement" => LocalRegistry::Advancements(&self.adv.tree),
            "minecraft:game_rule" => LocalRegistry::Rules(&self.level.rule_registry),
            "minecraft:predicate" => LocalRegistry::Json(ModdingSideOps::side_function_registry(
                self.side_state(),
                FunctionRegistry::Predicate,
            )?),
            "minecraft:item_modifier" => {
                LocalRegistry::Json(ModdingSideOps::side_function_registry(
                    self.side_state(),
                    FunctionRegistry::ItemModifier,
                )?)
            }
            "minecraft:slot_source" => LocalRegistry::Json(ModdingSideOps::side_function_registry(
                self.side_state(),
                FunctionRegistry::SlotSource,
            )?),
            "minecraft:loot_table" => LocalRegistry::Loot(self.items()),
            "minecraft:recipe" => LocalRegistry::Recipes(self.recipes()),
            "minecraft:trade_set" => LocalRegistry::Json(&self.stations().trades.sets),
            "minecraft:villager_trade" => LocalRegistry::Json(&self.stations().trades.trades),
            "minecraft:villager_profession" => {
                LocalRegistry::Professions(&self.stations().professions)
            }
            _ => LocalRegistry::Json(self.context_registry(registry)?),
        })
    }

    fn registry_datapacks(&self, registry: &str) -> Option<Arc<mod_api::DatapackRegistrySet>> {
        if self.is_logical_server() {
            self.mods.datapack_registries.clone()
        } else {
            self.side_received_registry_datapacks()
                .filter(|set| set.registry_available(registry))
        }
    }

    fn registry_sync(&self) -> Option<Arc<SyncData>> {
        self.side_registry_sync()
    }

    fn custom_registry(
        registry: &str,
    ) -> Option<std::sync::Arc<dyn mod_api::__private::RegistryDirectory>> {
        if registry == mod_api::HOLDER_SET_TYPES_REGISTRY {
            return Some(mod_api::__private::holder_set_type_directory());
        }
        mod_api::__private::custom_registry_directories()
            .iter()
            .find(|dir| dir.id() == registry)
            .cloned()
    }

    fn registry_has_entry(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        registry: &str,
        id: &str,
    ) -> bool {
        if let Some(dir) = Self::custom_registry(registry) {
            return dir.contains_id(id);
        }
        if let Some(names) = self.side_remote_registry_names() {
            if registry == "minecraft:game_rule" {
                return self.ui.rules.registry().position(id).is_some();
            }
            if registry == "minecraft:recipe_type" {
                return names
                    .builtin
                    .get(registry)
                    .is_some_and(|entries| recipe_type_has_entry(&entries.names, id));
            }
            return network_id(names.builtin, names.dynamic, registry, id).is_some()
                || self
                    .registry_datapacks(registry)
                    .is_some_and(|set| set.contains_entry(registry, id));
        }
        if registry == "minecraft:recipe_type" {
            return published_or_sync_recipe_type_has_entry(
                || {
                    (self.is_logical_server() && self.native_lifecycle.epoch().is_some())
                        .then(|| self.registry_sync())
                        .flatten()
                },
                id,
            );
        }
        if !self.is_logical_server() || self.native_lifecycle.epoch().is_none() {
            return false;
        }
        if self
            .registry_datapacks(registry)
            .is_some_and(|set| set.contains_entry(registry, id))
        {
            return true;
        }
        if let Some(table) = self.local_registry(registry) {
            return table.contains(id);
        }
        if registry == "minecraft:dimension" {
            return self.level(lp, id).is_some();
        }
        if registry == "minecraft:trial_spawner" {
            return sunrise_sim::mobs::trial_spawner::registry_contains(id).unwrap_or(false);
        }
        if let Some(found) = self
            .res
            .behaviours()
            .live_features()
            .and_then(|features| features.registry_contains(registry, id))
        {
            return found;
        }
        if let Some(found) = self
            .registry_generator_data(&lp.common)
            .and_then(|data| data.registry_contains(registry, id))
        {
            return found;
        }
        self.registry_sync()
            .is_some_and(|sync| network_id(&sync.builtin, &sync.dynamic, registry, id).is_some())
    }

    /// `RegistryAccess.lookup` followed by `HolderGetter.get`: unknown registry/entry is absent.
    fn registry_entry(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        registry: &str,
        id: &str,
    ) -> Option<RegistryEntry> {
        let registry = normalized(registry);
        let id = normalized(id);
        self.registry_has_entry(lp, &registry, &id).then_some(())?;
        Some(RegistryEntry::new(
            Identifier::parse(&registry).ok()?,
            Identifier::parse(&id).ok()?,
        ))
    }

    /// `HolderLookup.listElements`, from the same owners used by `registry_entry`.
    fn visit_registry_entries(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        registry: &str,
        visit: &mut dyn FnMut(&str) -> ControlFlow<()>,
    ) -> Result<ControlFlow<()>, RegistryReadError> {
        let registry = normalized(registry);
        if registry == "minecraft:recipe_type" {
            if let Some(names) = self.side_remote_registry_names() {
                let entries = names
                    .builtin
                    .get(&registry)
                    .ok_or(RegistryReadError::UnknownRegistry)?;
                return Ok(visit_recipe_types(&entries.names, visit));
            }
            return visit_published_or_sync_recipe_types(
                || {
                    (self.is_logical_server() && self.native_lifecycle.epoch().is_some())
                        .then(|| self.registry_sync())
                        .flatten()
                },
                visit,
            );
        }
        if !self.side_has_remote()
            && (!self.is_logical_server() || self.native_lifecycle.epoch().is_none())
        {
            return Err(RegistryReadError::Unavailable);
        }
        if let Some(dir) = Self::custom_registry(&registry) {
            for id in dir.entry_ids() {
                if visit(&id.to_string()).is_break() {
                    return Ok(ControlFlow::Break(()));
                }
            }
            return Ok(ControlFlow::Continue(()));
        }
        if let Some(set) = self.registry_datapacks(&registry)
            && let Ok(mut entries) = set.entries(&registry)
        {
            return Ok(entries.try_for_each(visit));
        }
        if let Some(names) = self.side_remote_registry_names() {
            if registry == "minecraft:game_rule" {
                return Ok(self.ui.rules.registry().registry_ids().try_for_each(visit));
            }
            return visit_network_entries(names.builtin, names.dynamic, &registry, visit);
        }
        if let Some(table) = self.local_registry(&registry) {
            return Ok(table.visit_ids(visit));
        }
        if registry == "minecraft:dimension" {
            let mut flow = visit(lp.common.lv.dim().id());
            if flow.is_continue() {
                ModdingSideOps::side_visit_parked_dimensions(self.side_state(), |dim| {
                    if flow.is_continue() {
                        flow = visit(dim.id());
                    }
                });
            }
            return Ok(flow);
        }
        if registry == "minecraft:trial_spawner" {
            return Ok(sunrise_sim::mobs::trial_spawner::registry_ids()
                .ok_or(RegistryReadError::UnknownRegistry)?
                .iter()
                .map(String::as_str)
                .try_for_each(visit));
        }
        if let Some(features) = self.res.behaviours().live_features()
            && let Some(entries) = features.registry_ids(&registry)
        {
            return Ok(entries.iter().map(String::as_str).try_for_each(visit));
        }
        if let Some(data) = self.registry_generator_data(&lp.common)
            && let Some(outcome) = data.visit_registry_ids(&registry, visit)
        {
            return Ok(outcome);
        }
        let sync = self.registry_sync().ok_or(RegistryReadError::Unavailable)?;
        visit_network_entries(&sync.builtin, &sync.dynamic, &registry, visit)
    }

    /// `Holder.is(TagKey)`: plain values are resolved again against the current table.
    /// An absent tag is false; an absent registry or entry is None.
    fn registry_entry_in_tag(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        entry: &RegistryEntry,
        tag: &str,
    ) -> Option<bool> {
        let registry = entry.registry.to_string();
        let id = entry.id.to_string();
        if registry == "minecraft:damage_type" && self.is_logical_server() {
            self.native_lifecycle.epoch()?;
            let damage = &self.health_resources.damage;
            return damage.id(&id).map(|id| damage.in_tag(id, &normalized(tag)));
        }
        if !self.registry_has_entry(lp, &registry, &id) {
            return None;
        }
        let tag = normalized(tag);
        if Self::custom_registry(&registry).is_some() {
            return crate::game::native_tags::custom_tag_by_name(
                ModdingSideOps::side_custom_tag_source(self.side_state()),
                &registry,
                &tag,
            )
            .contains(&entry.id);
        }
        if let Some(set) = self.registry_datapacks(&registry)
            && let Some(found) = set.tag_contains(&registry, &id, &tag)
        {
            return Some(found);
        }
        if let Some(names) = self.side_remote_registry_names() {
            let Some(index) = network_id(names.builtin, names.dynamic, &registry, &id) else {
                return Some(false);
            };
            return Some(
                names
                    .dynamic
                    .tag(&registry, &tag)
                    .is_some_and(|members| members.contains(&index)),
            );
        }
        if matches!(
            registry.as_str(),
            "minecraft:enchantment" | "minecraft:entity_type"
        ) {
            return Some(self.sync_tag_contains(&registry, &id, &tag));
        }
        if registry == "minecraft:slot_source" {
            return Some(ModdingSideOps::side_slot_source_tag_contains(
                self.side_state(),
                &tag,
                &id,
            ));
        }
        if registry == "minecraft:villager_trade" {
            return Some(
                self.stations()
                    .trades
                    .tags
                    .get(tag.as_ref())
                    .is_some_and(|members| members.iter().any(|member| member == &id)),
            );
        }
        let item_tags = match registry.as_str() {
            "minecraft:block" => Some(sunrise_items::items::TagRegistry::Block),
            "minecraft:item" => Some(sunrise_items::items::TagRegistry::Item),
            "minecraft:fluid" => Some(sunrise_items::items::TagRegistry::Fluid),
            _ => None,
        };
        if let Some(kind) = item_tags {
            return Some(
                self.items()
                    .tag_members(kind, &tag)
                    .is_some_and(|members| members.iter().any(|member| member == &id)),
            );
        }
        if let Some(found) = self
            .res
            .behaviours()
            .live_features()
            .and_then(|features| features.registry_tag_contains(&registry, &id, &tag))
        {
            return Some(found);
        }
        if let Some(found) = self
            .registry_generator_data(&lp.common)
            .and_then(|data| data.registry_tag_contains(&registry, &id, &tag))
        {
            return Some(found);
        }
        if let Some(tables) = crate::game::Side::world_tables(self.side_state())
            && let Some(kind) = registry.strip_prefix("minecraft:")
            && let Some(tags) = tables.pack_tags.get(kind)
        {
            return Some(
                tags.get(tag.as_ref())
                    .is_some_and(|members| members.contains(&id)),
            );
        }
        Some(self.sync_tag_contains(&registry, &id, &tag))
    }

    fn sync_tag_contains(&self, registry: &str, id: &str, tag: &str) -> bool {
        let Some(sync) = self.registry_sync() else {
            return false;
        };
        let Some(index) = network_id(&sync.builtin, &sync.dynamic, registry, id) else {
            return false;
        };
        sync.tags
            .registries
            .iter()
            .find(|tags| tags.registry == registry)
            .and_then(|tags| tags.tags.iter().find(|candidate| candidate.name == tag))
            .is_some_and(|tag| tag.ids.contains(&index))
    }

    fn registry_entry_key_slot(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        entry: &RegistryEntry,
    ) -> Option<u32> {
        if !self.registry_has_entry(lp, &entry.registry.to_string(), &entry.id.to_string()) {
            return None;
        }
        mod_api::__private::registry_entry_key_slot(entry)
    }
}

fn network_id(builtin: &Builtin, dynamic: &Dynamic, registry: &str, id: &str) -> Option<i32> {
    builtin
        .get(registry)
        .and_then(|entries| entries.id(id))
        .or_else(|| dynamic.id(registry, id))
        .or_else(|| {
            (dynamic.custom_components && registry == "minecraft:data_component_type")
                .then(|| sunrise_protocol::item::custom::id(id))
                .flatten()
        })
}

fn published_recipe_types() -> Option<Arc<[String]>> {
    mod_api::__private::RegistrationData::initial_registry("minecraft:recipe_type")
}

fn recipe_type_has_entry(builtin_entries: &[String], id: &str) -> bool {
    builtin_entries
        .iter()
        .any(|name| !name.is_empty() && name == id)
        || mod_api::__private::parts_installation::has_recipe_type(id)
}

fn visit_recipe_types(
    builtin_entries: &[String],
    visit: &mut dyn FnMut(&str) -> ControlFlow<()>,
) -> ControlFlow<()> {
    let flow = builtin_entries
        .iter()
        .map(String::as_str)
        .filter(|name| !name.is_empty())
        .try_for_each(&mut *visit);
    if flow.is_break() {
        return flow;
    }
    mod_api::__private::parts_installation::visit_recipe_types(&mut |id| {
        if builtin_entries.iter().any(|known| known == id) {
            ControlFlow::Continue(())
        } else {
            visit(id)
        }
    })
}

fn published_or_sync_recipe_type_has_entry(
    sync: impl FnOnce() -> Option<Arc<SyncData>>,
    id: &str,
) -> bool {
    if let Some(entries) = published_recipe_types() {
        return recipe_type_has_entry(&entries, id);
    }
    sync()
        .and_then(|sync| {
            sync.builtin
                .get("minecraft:recipe_type")
                .map(|entries| recipe_type_has_entry(&entries.names, id))
        })
        .unwrap_or(false)
}

fn visit_published_or_sync_recipe_types(
    sync: impl FnOnce() -> Option<Arc<SyncData>>,
    visit: &mut dyn FnMut(&str) -> ControlFlow<()>,
) -> Result<ControlFlow<()>, RegistryReadError> {
    if let Some(entries) = published_recipe_types() {
        return Ok(visit_recipe_types(&entries, visit));
    }
    let sync = sync().ok_or(RegistryReadError::Unavailable)?;
    let entries = sync
        .builtin
        .get("minecraft:recipe_type")
        .ok_or(RegistryReadError::UnknownRegistry)?;
    Ok(visit_recipe_types(&entries.names, visit))
}

fn visit_network_entries(
    builtin: &Builtin,
    dynamic: &Dynamic,
    registry: &str,
    visit: &mut dyn FnMut(&str) -> ControlFlow<()>,
) -> Result<ControlFlow<()>, RegistryReadError> {
    if let Some(ids) = builtin.get(registry) {
        let flow = ids
            .names
            .iter()
            .map(String::as_str)
            .filter(|name| !name.is_empty())
            .try_for_each(&mut *visit);
        if flow.is_break()
            || !dynamic.custom_components
            || registry != "minecraft:data_component_type"
        {
            return Ok(flow);
        }
        return Ok(sunrise_protocol::item::custom::entries()
            .filter(|(_, name)| ids.id(name).is_none())
            .map(|(_, name)| name)
            .try_for_each(visit));
    }
    Ok(dynamic
        .registries
        .get(registry)
        .ok_or(RegistryReadError::UnknownRegistry)?
        .iter()
        .map(|(name, _)| name.as_str())
        .try_for_each(visit))
}

/// Bind mod registry tags against admitted entries, dropping only tags with missing required members.
pub fn load_registry_tags(
    root: &std::path::Path,
    overlay: &sunrise_world::loot::PackOverlay<'_>,
    folder: &str,
    known: impl Fn(&str) -> bool,
) -> Result<BTreeMap<String, Vec<String>>, String> {
    use sunrise_world::{damage_source::resource_files, worldgen::tags::TagDefinitions};
    let tag_folder = format!("tags/{folder}");
    let mut files: BTreeMap<String, Vec<Vec<u8>>> = resource_files(root, &tag_folder) // LOOKUP
        .map_err(|error| error.to_string())?
        .into_iter()
        .map(|(id, bytes)| (id, vec![bytes]))
        .collect();
    for (id, versions) in overlay.tag_kind(folder) {
        files
            .entry(id)
            .or_default()
            .extend(versions.iter().cloned());
    }
    let mut files: Vec<_> = files.into_iter().collect(); // ORDER-FREE: sorted keys, re-sorted below
    files.sort_by_cached_key(|(id, _)| {
        let (namespace, path) = id.split_once(':').unwrap_or(("minecraft", id));
        (format!("{path}.json"), namespace.to_owned())
    });
    let mut definitions = TagDefinitions::default();
    for (id, versions) in files {
        // ORDER-FREE: sorted by path, namespace above
        for bytes in versions {
            if let Ok(json) = std::str::from_utf8(&bytes) {
                // TagLoader retains lower-priority members when a tag codec fails.
                let _ = definitions.apply_json(&id, "registry tags", json);
            }
        }
    }
    Ok(definitions
        .bind(|id, _| known(id).then(|| id.to_owned()))
        .tags)
}

/// Deferred server sync-data lookup for attachment codecs used outside an active LAN hub.
pub struct LazyServerSync {
    resources: PathBuf,
    item_data: Arc<sunrise_world::item_defaults::ItemData>,
    items: Arc<sunrise_items::items::Items>,
    loot_generation: Arc<LootGeneration>,
    generation_sources: Arc<dyn GenerationSources + Send + Sync>,
    loaded: OnceLock<Option<Arc<SyncData>>>,
}

impl LazyServerSync {
    pub fn new(
        resources: PathBuf,
        item_data: Arc<sunrise_world::item_defaults::ItemData>,
        items: Arc<sunrise_items::items::Items>,
        loot_generation: Arc<LootGeneration>,
        generation_sources: Arc<dyn GenerationSources + Send + Sync>,
    ) -> Self {
        Self {
            resources,
            item_data,
            items,
            loot_generation,
            generation_sources,
            loaded: OnceLock::new(),
        }
    }

    fn get(&self) -> Option<Arc<SyncData>> {
        self.loaded
            .get_or_init(|| {
                crate::game::lan_common::sync::sync_data(
                    &self.resources,
                    &self.item_data,
                    &self.items,
                    &sunrise_world::loot::PackOverlay::NONE,
                    &self.loot_generation,
                    &*self.generation_sources,
                )
                .ok()
            })
            .clone()
    }
}

/// Network/dynamic registry source carried inside a [`CodecRegistrySnapshot`].
pub enum CodecNetworkRegistries {
    Remote {
        builtin: Arc<Builtin>,
        dynamic: Arc<Dynamic>,
    },
    Server {
        sync: Option<Arc<SyncData>>,
        lazy: Option<LazyServerSync>,
        items: Arc<sunrise_items::items::Items>,
    },
}

/// Read-only registry snapshot backing [`mod_api::CodecContext`].
pub struct CodecRegistrySnapshot {
    pub is_client: bool,
    pub block_registry: &'static sunrise_world::registry::BlockRegistry,
    pub block_registries: Arc<sunrise_command::args::Registries>,
    pub datapacks: Option<Arc<mod_api::DatapackRegistrySet>>,
    pub rules: Arc<sunrise_game_data::gamerules::RuleRegistry>,
    pub live_features: Option<Arc<sunrise_world::worldgen::live::LiveFeatures>>,
    pub generator: Option<Arc<sunrise_world::worldgen::generator::GeneratorData>>,
    pub network: CodecNetworkRegistries,
}

impl CodecRegistrySnapshot {
    fn datapacks_for(&self, registry: &str) -> Option<&Arc<mod_api::DatapackRegistrySet>> {
        let set = self.datapacks.as_ref()?;
        (!self.is_client || set.registry_available(registry)).then_some(set)
    }

    fn registry_has_entry(&self, registry: &str, id: &str) -> bool {
        match &self.network {
            CodecNetworkRegistries::Remote { builtin, dynamic } => {
                if registry == "minecraft:game_rule" {
                    return self.rules.position(id).is_some();
                }
                if registry == "minecraft:recipe_type" {
                    return builtin
                        .get(registry)
                        .is_some_and(|entries| recipe_type_has_entry(&entries.names, id));
                }
                network_id(builtin, dynamic, registry, id).is_some()
                    || self
                        .datapacks_for(registry)
                        .is_some_and(|set| set.contains_entry(registry, id))
            }
            CodecNetworkRegistries::Server { sync, lazy, items } => {
                if self
                    .datapacks_for(registry)
                    .is_some_and(|set| set.contains_entry(registry, id))
                {
                    return true;
                }
                if registry == "minecraft:game_rule" {
                    return self.rules.position(id).is_some();
                }
                if registry == "minecraft:recipe_type" {
                    return published_or_sync_recipe_type_has_entry(|| sync.clone(), id);
                }
                if registry == "minecraft:loot_table" {
                    return items.has_loot_table(id);
                }
                if registry == "minecraft:dimension" {
                    return crate::game::Dim::exists(id);
                }
                if registry == "minecraft:trial_spawner" {
                    return sunrise_sim::mobs::trial_spawner::registry_contains(id)
                        .unwrap_or(false);
                }
                if let Some(found) = self
                    .live_features
                    .as_ref()
                    .and_then(|features| features.registry_contains(registry, id))
                {
                    return found;
                }
                if let Some(found) = self
                    .generator
                    .as_ref()
                    .and_then(|data| data.registry_contains(registry, id))
                {
                    return found;
                }
                sync.clone()
                    .or_else(|| lazy.as_ref().and_then(LazyServerSync::get))
                    .is_some_and(|sync| {
                        network_id(&sync.builtin, &sync.dynamic, registry, id).is_some()
                    })
            }
        }
    }
}

impl mod_api::__private::CodecRegistryBackend for CodecRegistrySnapshot {
    fn block_state_id(&self, name: &str) -> Option<mod_api::BlockState> {
        use crate::game::api_values::TryIntoApi as _;
        crate::game::native_block_states::parse(&self.block_registries, self.block_registry, name)?
            .try_into_api()
            .ok()
    }

    fn block_state_string(&self, state: mod_api::BlockState) -> Option<String> {
        use crate::game::api_values::TryIntoEngine as _;
        self.block_registry
            .state(state.try_into_engine(&()).ok()?)
            .map(crate::game::native_block_states::serialize)
    }

    fn registry_entry(&self, registry: &str, id: &str) -> Option<RegistryEntry> {
        let registry = normalized(registry);
        let id = normalized(id);
        self.registry_has_entry(&registry, &id).then_some(())?;
        Some(RegistryEntry::new(
            Identifier::parse(&registry).ok()?,
            Identifier::parse(&id).ok()?,
        ))
    }

    fn visit_registry_entries(
        &self,
        registry: &str,
        visit: &mut dyn FnMut(&str) -> ControlFlow<()>,
    ) -> Result<ControlFlow<()>, RegistryReadError> {
        let registry = normalized(registry);
        if let Some(set) = self.datapacks_for(&registry)
            && let Ok(mut entries) = set.entries(&registry)
        {
            return Ok(entries.try_for_each(visit));
        }
        match &self.network {
            CodecNetworkRegistries::Remote { builtin, dynamic } => {
                if registry == "minecraft:game_rule" {
                    return Ok(self.rules.registry_ids().try_for_each(visit));
                }
                if registry == "minecraft:recipe_type" {
                    let entries = builtin
                        .get(&registry)
                        .ok_or(RegistryReadError::UnknownRegistry)?;
                    return Ok(visit_recipe_types(&entries.names, visit));
                }
                visit_network_entries(builtin, dynamic, &registry, visit)
            }
            CodecNetworkRegistries::Server { sync, lazy, items } => {
                if registry == "minecraft:game_rule" {
                    return Ok(self.rules.registry_ids().try_for_each(visit));
                }
                if registry == "minecraft:recipe_type" {
                    return visit_published_or_sync_recipe_types(|| sync.clone(), visit);
                }
                if registry == "minecraft:loot_table" {
                    return Ok(items.loot_table_ids().try_for_each(visit));
                }
                if registry == "minecraft:dimension" {
                    return Ok(crate::game::Dim::all()
                        .into_iter()
                        .map(crate::game::Dim::id)
                        .try_for_each(visit));
                }
                if registry == "minecraft:trial_spawner" {
                    return Ok(sunrise_sim::mobs::trial_spawner::registry_ids()
                        .ok_or(RegistryReadError::UnknownRegistry)?
                        .iter()
                        .map(String::as_str)
                        .try_for_each(visit));
                }
                if let Some(features) = &self.live_features
                    && let Some(entries) = features.registry_ids(&registry)
                {
                    return Ok(entries.iter().map(String::as_str).try_for_each(visit));
                }
                if let Some(data) = &self.generator
                    && let Some(outcome) = data.visit_registry_ids(&registry, visit)
                {
                    return Ok(outcome);
                }
                let sync = sync
                    .clone()
                    .or_else(|| lazy.as_ref().and_then(LazyServerSync::get))
                    .ok_or(RegistryReadError::Unavailable)?;
                visit_network_entries(&sync.builtin, &sync.dynamic, &registry, visit)
            }
        }
    }

    fn visit_datapack_entries(
        &self,
        registry: &str,
        visit: &mut dyn FnMut(&str) -> ControlFlow<()>,
    ) -> Result<ControlFlow<()>, DatapackReadError> {
        let set = self
            .datapacks
            .as_ref()
            .ok_or(DatapackReadError::UnknownRegistry)?;
        if !set.registry_available(registry) {
            return Err(DatapackReadError::UnknownRegistry);
        }
        Ok(set.entries(registry)?.try_for_each(visit))
    }

    fn datapack_read(
        &self,
        registry: &str,
        entry: &str,
        visit: &mut dyn FnMut(&DatapackEntry),
    ) -> Result<(), DatapackReadError> {
        let set = self
            .datapacks
            .as_ref()
            .ok_or(DatapackReadError::UnknownRegistry)?;
        if !set.registry_available(registry) {
            return Err(DatapackReadError::UnknownRegistry);
        }
        visit(set.get(registry, entry)?);
        Ok(())
    }
}

/// Build a codec context backed by `snapshot`.
pub fn codec_context_from_snapshot(snapshot: Arc<CodecRegistrySnapshot>) -> SharedCodecContext {
    let backend: Arc<dyn mod_api::__private::CodecRegistryBackend> = snapshot;
    mod_api::__private::shared_codec_context(Some(backend))
}

impl<'g, G: crate::game::SideGame<'g>> NativeRegistryReads<'g> for G {}

use crate::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
use crate::game::side_ops::modapi_hooks::ModapiHooksSideGameExt as _;
use crate::game::side_ops::modapi_modding::ModapiModdingSideGameExt as _;
use crate::game::tables::{GameItems, WorldTablesExt};

#[cfg(test)]
mod network_entry_tests {
    use super::*;

    #[test]
    fn builtin_entries_visit_only_canonical_ids_in_numeric_order() {
        let builtin = Builtin::parse(
            r#"{"minecraft:item":{"entries":{
                "minecraft:Bad":{"protocol_id":2},
                "minecraft:apple":{"protocol_id":5},
                "stick":{"protocol_id":1}
            }}}"#,
        )
        .unwrap();
        let mut seen = Vec::new();
        assert_eq!(
            visit_network_entries(&builtin, &Dynamic::default(), "minecraft:item", &mut |id| {
                seen.push(id.to_owned());
                ControlFlow::Continue(())
            }),
            Ok(ControlFlow::Continue(()))
        );
        assert_eq!(seen, ["minecraft:stick", "minecraft:apple"]);
        let items = builtin.get("minecraft:item").unwrap();
        assert_eq!(items.id("minecraft:stick"), Some(1));
        assert_eq!(items.id("minecraft:Bad"), None);
        assert_eq!(items.id("minecraft:apple"), Some(5));
    }

    fn test_snapshot(network: CodecNetworkRegistries, is_client: bool) -> CodecRegistrySnapshot {
        static BLOCKS: OnceLock<sunrise_world::registry::BlockRegistry> = OnceLock::new();
        let block_registry = BLOCKS.get_or_init(|| {
            sunrise_world::registry::BlockRegistry::from_facts_json(
                br#"{"defaults":{"minecraft:air":0},"states":[["a",true,false,"","minecraft:air"]]}"#
                    .as_slice(),
            )
            .unwrap()
        });
        CodecRegistrySnapshot {
            is_client,
            block_registry,
            block_registries: Arc::new(sunrise_command::args::Registries::default()),
            datapacks: None,
            rules: Arc::new(sunrise_game_data::gamerules::RuleRegistry::vanilla()),
            live_features: None,
            generator: None,
            network,
        }
    }

    fn test_registration_data(
        registries: BTreeMap<String, Vec<String>>,
    ) -> mod_api::__private::RegistrationData {
        mod_api::__private::RegistrationData::new(
            registries,
            BTreeMap::new(),
            mod_api::InstanceDirectory::from_path(std::path::Path::new("unused")).unwrap(),
            mod_api::RuntimeEnvironment::new(
                mod_api::Dist::DedicatedServer,
                "26.3".into(),
                "test".into(),
                false,
            ),
        )
    }

    #[test]
    fn recipe_type_registry_lists_vanilla_and_mod_types_without_serializers_or_open_world() {
        use mod_api::__private::CodecRegistryBackend as _;
        struct RecipeTypeMod;
        #[mod_api::__subscriptions]
        impl mod_api::Hooks for RecipeTypeMod {
            fn register(&self, r: &mut dyn mod_api::Registrar, _: &mod_api::RegistrationContext) {
                r.register_recipe_type("alloying");
                r.register_recipe_type("grinding");
                // A serializer sharing an independently registered type ID still lists once.
                r.register_raw_recipe_serializer("grinding", "machine:grinding");
                r.register_raw_recipe_serializer("grinder_json", "machine:grinding");
                r.register_raw_recipe_serializer("crafting_extra", "minecraft:crafting");
            }
        }

        let no_world = test_snapshot(
            CodecNetworkRegistries::Server {
                sync: None,
                lazy: None,
                items: Arc::new(sunrise_items::items::Items::default()),
            },
            false,
        );

        // Before publication and with no open world, the registry is unavailable.
        assert_eq!(
            no_world.visit_registry_entries("minecraft:recipe_type", &mut |_| panic!(
                "unavailable registry visited"
            )),
            Err(RegistryReadError::Unavailable)
        );
        assert_eq!(
            no_world.registry_entry("minecraft:recipe_type", "minecraft:smelting"),
            None
        );

        // An available empty registry yields an empty list without panicking.
        let empty_data = test_registration_data([("minecraft:recipe_type".into(), vec![])].into());
        mod_platform::__private::with_test_registration_data(empty_data, || {
            assert_eq!(
                no_world.visit_registry_entries("minecraft:recipe_type", &mut |_| panic!(
                    "empty registry visited"
                )),
                Ok(ControlFlow::Continue(()))
            );
            assert_eq!(
                no_world.registry_entry("minecraft:recipe_type", "minecraft:smelting"),
                None
            );
        });

        let published = test_registration_data(
            [(
                "minecraft:recipe_type".into(),
                vec![
                    "minecraft:crafting".into(),
                    "minecraft:smelting".into(),
                    String::new(),
                ],
            )]
            .into(),
        );
        let mods: Arc<[mod_api::ModEntry]> =
            vec![mod_api::ModEntry::new("machine", Box::new(RecipeTypeMod))].into();
        mod_platform::__private::with_test_registration_data(published, || {
            mod_platform::testing::with_mods(mods.clone(), || {
                mod_platform::__private::part_tests::install_parts_fixture(&mods).unwrap();
                // Readable once published without an open world; lists vanilla and mod types once.
                let mut seen = Vec::new();
                assert_eq!(
                    no_world.visit_registry_entries("recipe_type", &mut |id| {
                        seen.push(id.to_owned());
                        ControlFlow::Continue(())
                    }),
                    Ok(ControlFlow::Continue(()))
                );
                seen.sort();
                assert_eq!(
                    seen,
                    [
                        "machine:alloying",
                        "machine:grinding",
                        "minecraft:crafting",
                        "minecraft:smelting",
                    ]
                );
                assert!(
                    no_world
                        .registry_entry("minecraft:recipe_type", "minecraft:smelting")
                        .is_some()
                );
                assert!(
                    no_world
                        .registry_entry("minecraft:recipe_type", "machine:alloying")
                        .is_some()
                );
                assert_eq!(
                    no_world.registry_entry("minecraft:recipe_type", "machine:grinder_json"),
                    None
                );
                assert_eq!(
                    no_world.registry_entry("minecraft:recipe_type", "machine:crafting_extra"),
                    None
                );
                // Published reads never invoke the server sync fallback (which loads recipes).
                assert!(published_or_sync_recipe_type_has_entry(
                    || panic!("published recipe_type lookup must not invoke sync fallback"),
                    "machine:alloying",
                ));
                assert_eq!(
                    visit_published_or_sync_recipe_types(
                        || panic!("published recipe_type visit must not invoke sync fallback"),
                        &mut |_| ControlFlow::Break(()),
                    ),
                    Ok(ControlFlow::Break(())),
                );

                // Early stop via ControlFlow::Break(()).
                let mut visited = 0usize;
                assert_eq!(
                    no_world.visit_registry_entries("minecraft:recipe_type", &mut |_| {
                        visited += 1;
                        ControlFlow::Break(())
                    }),
                    Ok(ControlFlow::Break(()))
                );
                assert_eq!(visited, 1);

                // Malformed inputs never panic.
                for bad in ["", ":::", "bad id!!", "minecraft:not_a_registry"] {
                    assert!(
                        no_world
                            .visit_registry_entries(bad, &mut |_| {
                                panic!("invalid registry visited")
                            })
                            .is_err()
                    );
                    assert_eq!(no_world.registry_entry(bad, "minecraft:smelting"), None);
                    assert_eq!(no_world.registry_entry("minecraft:recipe_type", bad), None);
                }

                // Remote client snapshot deduplicates builtin + mod recipe types and excludes serializers.
                let builtin = Arc::new(
                    Builtin::parse(
                        r#"{"minecraft:recipe_type":{"entries":{
                            "minecraft:crafting":{"protocol_id":0},
                            "machine:grinding":{"protocol_id":1}
                        }}}"#,
                    )
                    .unwrap(),
                );
                let remote = test_snapshot(
                    CodecNetworkRegistries::Remote {
                        builtin,
                        dynamic: Arc::new(Dynamic::default()),
                    },
                    true,
                );
                let mut remote_seen = Vec::new();
                assert_eq!(
                    remote.visit_registry_entries("minecraft:recipe_type", &mut |id| {
                        remote_seen.push(id.to_owned());
                        ControlFlow::Continue(())
                    }),
                    Ok(ControlFlow::Continue(()))
                );
                remote_seen.sort();
                assert_eq!(
                    remote_seen,
                    ["machine:alloying", "machine:grinding", "minecraft:crafting"]
                );
                assert!(
                    remote
                        .registry_entry("minecraft:recipe_type", "machine:alloying")
                        .is_some()
                );
                assert_eq!(
                    remote.registry_entry("minecraft:recipe_type", "machine:grinder_json"),
                    None
                );

                // Remote snapshot lacking minecraft:recipe_type reports UnknownRegistry.
                let missing_remote = test_snapshot(
                    CodecNetworkRegistries::Remote {
                        builtin: Arc::new(Builtin::default()),
                        dynamic: Arc::new(Dynamic::default()),
                    },
                    true,
                );
                assert_eq!(
                    missing_remote
                        .visit_registry_entries("minecraft:recipe_type", &mut |_| panic!(
                            "unknown registry visited"
                        )),
                    Err(RegistryReadError::UnknownRegistry)
                );
                assert_eq!(
                    missing_remote.registry_entry("minecraft:recipe_type", "machine:alloying"),
                    None
                );
            });
        });
    }
}
