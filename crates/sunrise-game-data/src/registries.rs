//! Registry contents and source state that commands validate and complete
//! arguments against (what the server's registry access holds).
use std::collections::BTreeMap;

/// A selector token a mod registered: the word after `@` and the base selection it parses to,
/// before its `[...]` options.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SelectorToken {
    pub name: String,
    /// The completion's tooltip, a translation key.
    pub tooltip: String,
    /// Only players are candidates (`type=minecraft:player`).
    pub players_only: bool,
    /// At most this many results (`usize::MAX`: no limit).
    pub limit: usize,
    /// A `sort=` value: `nearest`, `furthest`, `random` or `arbitrary`.
    pub sort: &'static str,
}
/// Who a completion is for: the player typing, whose command permission level is
/// [`Registries::permission`]. A mod's own completion - the argument type's `suggest`, or the
/// suggestion provider it declares - decides what to offer. The engine keeps `suggest`'s answer
/// as it comes and, for a provider, keeps only the candidates that match the typed text.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CommandSender {
    /// The player's UUID.
    pub uuid: u128,
    /// Their account name.
    pub name: String,
}
/// Registry contents and source state used to validate and complete arguments.
#[derive(Clone, Debug, Default)]
pub struct Registries {
    /// Permission level of the command source.
    pub permission: u8,
    /// The player a completion is for, while a mod's argument type completes the text or the
    /// provider it declares answers it; `None` for the console and for a client completing its own
    /// commands before its profile is known.
    pub sender: Option<CommandSender>,
    pub items: Vec<String>,
    pub item_tags: Vec<String>,
    /// Block id -> (property, allowed values).
    pub blocks: BTreeMap<String, Vec<(String, Vec<String>)>>, // LOOKUP
    pub block_tags: Vec<String>,
    /// Entity types that `summon` can create.
    pub summonable: Vec<String>,
    /// Every entity type (selector `type=`).
    pub entity_types: Vec<String>,
    pub effects: Vec<String>,
    pub enchantments: Vec<String>,
    /// The world's bound enchantment tags once installed; `None` falls back to the export's.
    pub enchantment_tags: Option<Vec<String>>,
    pub structures: Vec<String>,
    pub biomes: Vec<String>,
    pub dimensions: Vec<String>,
    pub clocks: Vec<String>,
    pub timelines: Vec<String>,
    pub time_markers: Vec<String>,
    pub advancements: Vec<String>,
    /// Game rule name -> integer-valued.
    pub game_rules: Vec<(String, bool)>,
    pub players: Vec<String>,
    /// A dedicated server's lists, for the completions of `/op`, `/deop`, `/pardon`, `/pardon-ip` and
    /// `/whitelist`: the operators' names, the banned names and addresses, the whitelisted names.
    pub ops: Vec<String>,
    pub banned_players: Vec<String>,
    pub banned_ips: Vec<String>,
    pub whitelisted: Vec<String>,
    /// `ClientSuggestionProvider.customCompletionSuggestions`: the extra chat
    /// completions the server sent (ClientboundCustomChatCompletionsPacket),
    /// each once.
    pub custom_completions: std::collections::BTreeSet<String>, // LOOKUP
    /// Scoreboard objective names, team names and tracked score holders.
    pub objectives: Vec<String>,
    pub teams: Vec<String>,
    pub tracked: Vec<String>,
    /// Loaded datapack functions (`ns:path`) and function tags (`ns:path`).
    pub functions: Vec<String>,
    /// `/data ... storage` ids.
    pub storages: Vec<String>,
    /// Boss bar ids and datapack predicate ids.
    pub bossbars: Vec<String>,
    pub predicates: Vec<String>,
    pub item_modifiers: Vec<String>,
    pub schedules: Vec<String>,
    pub stopwatches: Vec<String>,
    pub recipes: Vec<String>,
    pub sounds: Vec<String>,
    pub damage_types: Vec<String>,
    pub attributes: Vec<String>,
    pub loot_tables: Vec<String>,
    pub templates: Vec<String>,
    pub random_sequences: Vec<String>,
    pub datapacks_enabled: Vec<String>,
    pub datapacks_disabled: Vec<String>,
    pub function_tags: Vec<String>,
    /// The block the source is looking at (relevant coordinates).
    pub target_block: Option<[i32; 3]>,
    /// `ClientSuggestionProvider.getSelectedEntities`: the UUID of the
    /// entity under the crosshair (`Entity.getStringUUID`), if any.
    pub selected_entities: Vec<String>,
    /// `ClientSuggestionProvider.getAbsoluteCoordinates`: the exact point of
    /// that block hit, each coordinate as `%.2f` (`Locale.ROOT`).
    pub target_point: Option<[String; 3]>,
    /// Every registry's element and tag ids (`minecraft:item` -> ...), as
    /// the server's registry access and reloadable registries hold them.
    pub by_registry: BTreeMap<String, RegistryIds>, // LOOKUP
    /// Mod selector tokens in host token-name order or in the order received from the server.
    pub selector_tokens: Vec<SelectorToken>,
    /// Blocks whose default state has a block entity.
    pub block_entities: std::collections::BTreeSet<String>, // LOOKUP
    /// Block tag -> member blocks.
    pub block_tag_members: BTreeMap<String, Vec<String>>, // LOOKUP
    /// Data component types with a codec (not transient).
    pub persistent_components: Vec<String>,
    /// Recipes `/recipe` can give (not special).
    pub learnable_recipes: Vec<String>,
    /// Advancement id -> criterion names.
    pub advancement_criteria: BTreeMap<String, Vec<String>>, // LOOKUP
    /// World clock -> time markers shown in commands.
    pub clock_time_markers: BTreeMap<String, Vec<String>>, // LOOKUP
    /// Trigger objectives the source may use (`/trigger` suggestions).
    pub trigger_objectives: Vec<String>,
    /// Objectives with the `trigger` criterion -> holder -> whether its score is locked.
    pub trigger_scores: BTreeMap<String, BTreeMap<String, bool>>, // LOOKUP
    /// The `ConfiguredFeature` codec for an inline `minecraft:worldgen/feature`
    /// value (`ResourceOrIdArgument`), where the source has the server's live
    /// features; None leaves the decode to when the command runs.
    pub inline_feature: Option<InlineFeatureCheck>,
    /// The common custom particle codecs available to `ParticleArgument`.
    pub particle_options: Option<DecodeParticleOptions>,
}

/// Read the registered particle type's fields. `None` leaves built-in arguments
/// on their vanilla path; `Some(Err(_))` means the type refused its options.
pub type DecodeParticleOptions =
    fn(&str, &sunrise_core::nbt::Compound) -> Option<Result<mod_vocab::ParticleOptions, String>>;

/// A codec check of an inline value: its error message when it does not decode.
#[derive(Clone)]
pub struct InlineFeatureCheck(
    std::sync::Arc<dyn Fn(&sunrise_core::nbt::Tag) -> Result<(), String> + Send + Sync>,
);
impl InlineFeatureCheck {
    pub fn new(
        check: impl Fn(&sunrise_core::nbt::Tag) -> Result<(), String> + Send + Sync + 'static,
    ) -> Self {
        Self(std::sync::Arc::new(check))
    }
    pub fn check(&self, value: &sunrise_core::nbt::Tag) -> Result<(), String> {
        (self.0)(value)
    }
}
impl std::fmt::Debug for InlineFeatureCheck {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("InlineFeatureCheck(..)")
    }
}
/// The ids and tag ids of one registry.
#[derive(Clone, Debug, Default)]
pub struct RegistryIds {
    pub ids: Vec<String>,
    pub tags: Vec<String>,
}
const EMPTY: &[String] = &[];
/// ClientboundCustomChatCompletionsPacket.Action.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CustomCompletionAction {
    Add,
    Remove,
    Set,
}
impl CustomCompletionAction {
    /// `Action.BY_ID`: `ByIdMap.continuous` with `OutOfBoundsStrategy.ZERO`,
    /// so an unknown id is `ADD`.
    pub fn from_id(id: i32) -> Self {
        match id {
            1 => Self::Remove,
            2 => Self::Set,
            _ => Self::Add,
        }
    }
}
/// `ClientSuggestionProvider.modifyCustomCompletions`: the server adds,
/// removes or replaces the extra chat completions.
pub fn modify_custom_completions(
    set: &mut std::collections::BTreeSet<String>, // LOOKUP
    action: CustomCompletionAction,
    entries: &[String],
) {
    match action {
        CustomCompletionAction::Add => set.extend(entries.iter().cloned()),
        CustomCompletionAction::Remove => {
            for e in entries {
                set.remove(e);
            }
        }
        CustomCompletionAction::Set => {
            set.clear();
            set.extend(entries.iter().cloned());
        }
    }
}
impl Registries {
    /// `ClientSuggestionProvider.getCustomTabSuggestions`: what chat (not a
    /// command) completes, the online players' names with the server's custom
    /// completions, each once.
    pub fn custom_tab_suggestions(&self) -> std::collections::BTreeSet<&str> {
        self.players
            .iter()
            .chain(&self.custom_completions)
            .map(String::as_str)
            .collect()
    }
    /// Fill what the game did not build itself from vanilla's exported
    /// registries (`command-registries.json`, written by
    /// `VanillaCommandParseOracle registries`): built-in registries such as
    /// mob effects, data component types and dialogs, block entities and tag
    /// members. Registries that data packs reload stay with the game.
    pub fn fill_from_export(&mut self, r: &serde_json::Value) {
        fn strings(v: &serde_json::Value) -> Vec<String> {
            v.as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|x| x.as_str().map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default()
        }
        let fill = |field: &mut Vec<String>, key: &str| {
            if field.is_empty() {
                *field = strings(&r[key]);
            }
        };
        fill(&mut self.effects, "effects");
        fill(&mut self.enchantments, "enchantments");
        fill(&mut self.attributes, "attributes");
        fill(&mut self.damage_types, "damage_types");
        fill(&mut self.templates, "templates");
        fill(&mut self.persistent_components, "persistent_components");
        fill(&mut self.learnable_recipes, "learnable_recipes");
        if self.summonable.is_empty() {
            self.summonable = strings(&r["summonable"]);
            self.summonable.sort();
            self.summonable.dedup();
        }
        if self.entity_types.is_empty() {
            self.entity_types = strings(&r["entity_types"]);
            self.entity_types.sort();
            self.entity_types.dedup();
        }
        const RELOADED: [&str; 5] = [
            "minecraft:advancement",
            "minecraft:recipe",
            "minecraft:loot_table",
            "minecraft:predicate",
            "minecraft:item_modifier",
        ];
        // ORDER-FREE: keyed inserts into a BTreeMap
        for (name, entry) in r["by_registry"].as_object().into_iter().flatten() {
            // ORDER-FREE: keyed inserts into a BTreeMap
            if RELOADED.contains(&name.as_str()) || self.by_registry.contains_key(name) {
                continue;
            }
            // Appended mod entries can hide vanilla ids from a binary search (#6129).
            let mut ids = strings(&entry["ids"]);
            ids.sort_unstable();
            ids.dedup();
            self.by_registry.insert(
                name.clone(),
                RegistryIds {
                    ids,
                    tags: strings(&entry["tags"]),
                },
            );
        }
        // `CommandSourceStack.getAvailableSounds` lists built-in sound events;
        // a dedicated server does not open the client's sound definitions.
        if self.sounds.is_empty()
            && let Some(events) = self.by_registry.get("minecraft:sound_event")
        {
            self.sounds.clone_from(&events.ids);
        }
        if self.block_entities.is_empty() {
            self.block_entities = strings(&r["block_entities"]).into_iter().collect();
        }
        if self.block_tag_members.is_empty() {
            // ORDER-FREE: keyed inserts into a BTreeMap
            for (tag, members) in r["block_tag_members"].as_object().into_iter().flatten() {
                // ORDER-FREE: keyed inserts into a BTreeMap
                self.block_tag_members.insert(tag.clone(), strings(members));
            }
        }
        if self.clock_time_markers.is_empty() {
            // ORDER-FREE: keyed inserts into a BTreeMap
            for (clock, markers) in r["clock_time_markers"].as_object().into_iter().flatten() {
                // ORDER-FREE: keyed inserts into a BTreeMap
                self.clock_time_markers
                    .insert(clock.clone(), strings(markers));
            }
        }
        if self.advancement_criteria.is_empty() {
            // ORDER-FREE: keyed inserts into a BTreeMap
            for (id, criteria) in r["advancement_criteria"].as_object().into_iter().flatten() {
                // ORDER-FREE: keyed inserts into a BTreeMap
                self.advancement_criteria
                    .insert(id.clone(), strings(criteria));
            }
        }
    }
    /// Only what [`Self::fill_from_export`] takes from an export, to keep
    /// in place of the export itself (a third of its memory).
    pub fn from_export(r: &serde_json::Value) -> Self {
        let mut out = Self::default();
        out.fill_from_export(r);
        out
    }
    /// [`Self::fill_from_export`] from an export already read with
    /// [`Self::from_export`]: each field the game left empty, each registry
    /// it did not list.
    pub fn fill_from_exported(&mut self, e: &Self) {
        let fill = |field: &mut Vec<String>, from: &Vec<String>| {
            if field.is_empty() {
                field.clone_from(from);
            }
        };
        fill(&mut self.effects, &e.effects);
        fill(&mut self.enchantments, &e.enchantments);
        fill(&mut self.attributes, &e.attributes);
        fill(&mut self.damage_types, &e.damage_types);
        fill(&mut self.templates, &e.templates);
        fill(&mut self.persistent_components, &e.persistent_components);
        fill(&mut self.learnable_recipes, &e.learnable_recipes);
        fill(&mut self.sounds, &e.sounds);
        if self.summonable.is_empty() {
            self.summonable.clone_from(&e.summonable);
            self.summonable.sort();
            self.summonable.dedup();
        }
        if self.entity_types.is_empty() {
            self.entity_types.clone_from(&e.entity_types);
            self.entity_types.sort();
            self.entity_types.dedup();
        }
        // ORDER-FREE: keyed inserts into a BTreeMap
        for (name, ids) in &e.by_registry {
            // ORDER-FREE: keyed inserts into a BTreeMap
            if !self.by_registry.contains_key(name) {
                self.by_registry.insert(name.clone(), ids.clone());
            }
        }
        if self.block_entities.is_empty() {
            self.block_entities.clone_from(&e.block_entities);
        }
        if self.block_tag_members.is_empty() {
            self.block_tag_members.clone_from(&e.block_tag_members);
        }
        if self.clock_time_markers.is_empty() {
            self.clock_time_markers.clone_from(&e.clock_time_markers);
        }
        if self.advancement_criteria.is_empty() {
            self.advancement_criteria
                .clone_from(&e.advancement_criteria);
        }
    }
    /// Add the damage catalog's types ([`Self::damage_types`]: content mods'
    /// and the world's packs' with vanilla's) to the commands'
    /// `minecraft:damage_type` ids, which the export lists for vanilla alone.
    /// `ResourceArgument` looks a type up in the server's registries, so
    /// `/damage` takes every type the world has. The export's tags stay. The
    /// ids are replaced, not extended: `by_registry` outlives a world, and a
    /// pack's type must not stay accepted in the next world opened.
    pub fn sync_damage_type_ids(&mut self) {
        if self.damage_types.is_empty() {
            return;
        }
        let mut ids = self.damage_types.clone();
        ids.sort();
        ids.dedup();
        self.by_registry
            .entry("minecraft:damage_type".into())
            .or_default()
            .ids = ids;
    }
    /// The world's enchantment ids (vanilla's, content mods' and the world's packs'), in both
    /// views the codecs read: `enchantments` and `by_registry`'s `minecraft:enchantment`, which
    /// [`Self::ids`] reads first and the export fills with vanilla's alone. Sorted and
    /// deduplicated; the export's tags stay. Replaced, not extended, as
    /// [`Self::sync_damage_type_ids`] does.
    pub fn set_enchantment_ids(&mut self, ids: impl IntoIterator<Item = String>) {
        let mut ids: Vec<String> = ids.into_iter().collect();
        ids.sort();
        ids.dedup();
        self.enchantments = ids.clone();
        self.by_registry
            .entry("minecraft:enchantment".into())
            .or_default()
            .ids = ids;
    }
    /// The element ids of a registry (sorted).
    pub fn ids(&self, registry: &str) -> &[String] {
        if let Some(r) = self.by_registry.get(registry) {
            return &r.ids;
        }
        match registry {
            "minecraft:item" => &self.items,
            "minecraft:entity_type" => &self.entity_types,
            "minecraft:mob_effect" => &self.effects,
            "minecraft:enchantment" => &self.enchantments,
            "minecraft:worldgen/structure" => &self.structures,
            "minecraft:worldgen/biome" => &self.biomes,
            "minecraft:world_clock" => &self.clocks,
            "minecraft:timeline" => &self.timelines,
            "minecraft:attribute" => &self.attributes,
            "minecraft:damage_type" => &self.damage_types,
            "minecraft:sound_event" => &self.sounds,
            "minecraft:predicate" => &self.predicates,
            "minecraft:item_modifier" => &self.item_modifiers,
            "minecraft:loot_table" => &self.loot_tables,
            "minecraft:recipe" => &self.recipes,
            "minecraft:advancement" => &self.advancements,
            _ => EMPTY,
        }
    }
    /// The tag ids of a registry (sorted).
    pub fn tags(&self, registry: &str) -> &[String] {
        if let Some(r) = self.by_registry.get(registry) {
            return &r.tags;
        }
        match registry {
            "minecraft:item" => &self.item_tags,
            "minecraft:block" => &self.block_tags,
            _ => EMPTY,
        }
    }
}

#[cfg(test)]
mod tests {
    /// Binary search finds both vanilla and appended mod entries after loading the export (#6129).
    #[test]
    fn an_exports_merged_entries_read_sorted() {
        let registries = Registries::from_export(&serde_json::json!({"by_registry": {
            "minecraft:worldgen/biome": {"ids": [
                "minecraft:plains", "minecraft:wooded_badlands", "ae2:spatial_storage",
                "tconstruct:skyslime", "minecraft:plains",
            ]},
        }}));
        let ids = registries.ids("minecraft:worldgen/biome");
        assert_eq!(
            ids,
            [
                "ae2:spatial_storage",
                "minecraft:plains",
                "minecraft:wooded_badlands",
                "tconstruct:skyslime",
            ]
        );
        for id in [
            "minecraft:wooded_badlands",
            "ae2:spatial_storage",
            "tconstruct:skyslime",
        ] {
            assert!(ids.binary_search_by(|known| known.as_str().cmp(id)).is_ok());
        }
    }

    /// A content mod's enchantment reaches the ids an item component's enchantment map is
    /// checked against (#5607): the export's vanilla-only `by_registry` list no longer hides it,
    /// and the export's tags stay.
    #[test]
    fn set_enchantment_ids_reach_the_registry_view_the_codecs_read() {
        let mut registries = Registries::default();
        registries.by_registry.insert(
            "minecraft:enchantment".into(),
            super::RegistryIds {
                ids: vec!["minecraft:sharpness".into()],
                tags: vec!["minecraft:curse".into()],
            },
        );
        registries.set_enchantment_ids(["minecraft:sharpness".into(), "bwncr:silence".into()]);
        assert_eq!(
            registries.ids("minecraft:enchantment"),
            ["bwncr:silence", "minecraft:sharpness"]
        );
        assert_eq!(
            registries.enchantments,
            ["bwncr:silence", "minecraft:sharpness"]
        );
        assert_eq!(
            registries.by_registry["minecraft:enchantment"].tags,
            ["minecraft:curse"]
        );
    }

    use super::Registries;

    /// A content mod's damage type joins vanilla's in the commands' ids, the
    /// export's tags stay, and a second world open lists each type once.
    #[test]
    fn damage_type_ids_take_the_catalogs_types() {
        let export = Registries::from_export(&serde_json::json!({
            "by_registry": {"minecraft:damage_type": {
                "ids": ["minecraft:fall", "minecraft:magic"],
                "tags": ["minecraft:is_fall"],
            }},
        }));
        let mut reg = Registries {
            damage_types: vec![
                "minecraft:magic".into(),
                "example:test".into(),
                "minecraft:fall".into(),
            ],
            ..Registries::default()
        };
        reg.fill_from_exported(&export);
        assert_eq!(
            reg.ids("minecraft:damage_type"),
            ["minecraft:fall", "minecraft:magic"],
            "the export alone lists vanilla's types"
        );
        for _ in 0..2 {
            reg.sync_damage_type_ids();
            assert_eq!(
                reg.ids("minecraft:damage_type"),
                ["example:test", "minecraft:fall", "minecraft:magic"]
            );
            assert_eq!(reg.tags("minecraft:damage_type"), ["minecraft:is_fall"]);
        }
        // The next world, without the pack: its type is no longer accepted.
        reg.damage_types = vec!["minecraft:fall".into(), "minecraft:magic".into()];
        reg.sync_damage_type_ids();
        assert_eq!(
            reg.ids("minecraft:damage_type"),
            ["minecraft:fall", "minecraft:magic"]
        );
    }
}
