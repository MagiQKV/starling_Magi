//! Loot data: the documents a data generation loads, the tags they name, and the bound generation every evaluator rolls from.
pub mod access;
pub mod bind;
mod component_validation;
pub mod conditions;
pub mod eval;
pub mod functions;
pub mod global_modifiers;
pub mod kinds;
mod location;
mod luck;
pub mod pool;
pub mod providers;
pub mod roll_random;
pub mod schema;
pub mod tree;
pub mod visit;
pub use location::{
    LootLocation, block_entity_matches, component_value_equals, components_match,
    exact_components_match, location_offset, location_offset_tag, reads_block_entity,
};
pub use luck::{MAX_BONUS_ROLLS, MAX_LUCK, bounded_luck, entry_weight, pool_rolls, weight_draw};
pub mod number;
pub mod query;
use component_validation::{refuse, refused_entries};
pub use component_validation::{
    validate_entity_predicate, validate_item_modifier, validate_item_predicate,
    validate_loot_condition, validate_loot_table, validate_slot_source,
    validate_typed_loot_condition,
};
mod component_validation_nbt;
pub use component_validation_nbt::{
    validate_item_modifier_tag, validate_loot_condition_tag, validate_loot_table_tag,
};
mod number_validation;
pub use number_validation::{
    number as validate_number_provider, number_tag as validate_number_provider_tag,
};
#[path = "loot_types.rs"]
pub mod types;
mod views;
pub use query::LootAbilityTool;
#[path = "loot/tags.rs"]
mod loot_tags;
pub use loot_tags::{ItemTagNames, LootTags};

/// Ordered tag bindings for a single registry, keyed by tag ID.
pub type RegistryTags = HashMap<String, Vec<String>>;
use serde_json::Value;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs, io,
    path::Path,
    sync::{Arc, Mutex, OnceLock, Weak},
};
use sunrise_core::fast_hash::FxHashMap;
use sunrise_core::identifier::Identifier;
use {
    crate::{lazy_json::LazyJson, native_load_context::LoadContext},
    sunrise_core::nbt::{Compound, Tag},
};

/// One pack's copy of the recipe priorities, before JSON or conditions are decoded.
#[derive(Debug, PartialEq, Eq, Hash)]
pub struct RecipePriorityLayer {
    pub pack: String,
    pub path: &'static str,
    pub contents: Result<Vec<u8>, String>,
}

/// Raw data-pack files over the game's own data, by `<kind>/<ns>:<path>`, each id's files in pack order.
#[derive(Clone, Copy)]
pub struct PackOverlay<'a> {
    /// Immutable enabled package IDs for this owning server data load.
    pub conditions: &'a crate::conditions::LoadConditions,
    pub files: &'a [(String, Vec<Vec<u8>>)],
    /// Recipe-priority layers, lowest pack first. Kept separately from path winners.
    pub priority_layers: &'a [RecipePriorityLayer],
}
impl PackOverlay<'static> {
    /// No packs: the tables are the resource root's alone.
    pub const NONE: Self = Self {
        files: &[],
        conditions: &crate::conditions::LoadConditions::vanilla(),
        priority_layers: &[],
    };
}
impl Default for PackOverlay<'_> {
    fn default() -> Self {
        PackOverlay::NONE
    }
}
impl<'a> PackOverlay<'a> {
    /// A pack view with the built-in package only; engine-owned server loads supply their captured `conditions`.
    pub const fn new(files: &'a [(String, Vec<Vec<u8>>)]) -> Self {
        Self {
            files,
            ..PackOverlay::NONE
        }
    }
    /// The overlay's files under `<kind>/`, with the prefix stripped.
    pub fn kind(&self, kind: &str) -> impl Iterator<Item = (&str, &Vec<Vec<u8>>)> {
        let prefix = format!("{kind}/");
        self.files
            .iter()
            .filter_map(move |(key, files)| Some((key.strip_prefix(&prefix)?, files)))
    }
    /// The overlay's tag files of one registry over every namespace, keyed by the tag id `<ns>:<path>`.
    pub fn tag_kind(&self, registry: &str) -> impl Iterator<Item = (String, &Vec<Vec<u8>>)> {
        let prefix = format!("{registry}/");
        self.files.iter().filter_map(move |(key, files)| {
            let rest = key.strip_prefix("tags/")?;
            let (ns, path) = rest.split_once(':')?;
            let path = path.strip_prefix(&prefix)?;
            Some((format!("{ns}:{path}"), files))
        })
    }
    /// The last pack's file for an id, as `ResourceManager.listMatchingResources` hands out.
    pub fn top(files: &[Vec<u8>]) -> &[u8] {
        files.last().map(Vec::as_slice).unwrap_or_default()
    }
}

/// Engine readers and editors for live loot parameters, candidates and output lists.
pub use mod_api::__private::{
    LootListAccess, LootStackAccess, LootStackEditAccess, LootToolAccess,
};
pub use mod_api::{ExplorationMap as ApiExplorationMap, LootBlockView, LootExplorationView};

/// Loot documents, bound tags and the one bound generation they were decoded into.
pub struct LootData {
    generation: Arc<bind::LootGeneration>,
    component_defaults: Arc<HashMap<String, Compound>>,
    copies_entity_nbt: bool,
    tables: Arc<LootTables>,
    global_modifiers: Arc<global_modifiers::GlobalLootModifiers>,
    modifiers: Arc<HashMap<String, Value>>,
    predicates: Arc<HashMap<String, Value>>,
    slot_sources: HashMap<String, Value>,
    primary_answers: crate::enchantment_answers::AnswerTable,
    support_answers: crate::enchantment_answers::AnswerTable,
    tags: Arc<loot_tags::BoundTags>,
    item_tag_names: Option<ItemTagNames>,
}

impl Default for LootData {
    fn default() -> Self {
        Self {
            generation: default_generation(),
            component_defaults: Arc::default(),
            copies_entity_nbt: false,
            tables: Arc::default(),
            global_modifiers: Arc::default(),
            modifiers: Arc::default(),
            predicates: Arc::default(),
            slot_sources: HashMap::new(),
            primary_answers: Default::default(),
            support_answers: Default::default(),
            tags: Arc::default(),
            item_tag_names: None,
        }
    }
}

pub(crate) struct EmptySources;

impl crate::rows::RegistryRows for EmptySources {
    fn row(&self, _: crate::rows::RowRegistry, _: &Identifier) -> Option<u32> {
        None
    }
    fn has_tag(&self, _: crate::rows::RowRegistry, _: &Identifier, _: u32) -> bool {
        false
    }
}

impl bind::GenerationSources for EmptySources {
    fn rows(&self) -> &dyn crate::rows::RegistryRows {
        self
    }
    fn has_entry(&self, _: kinds::RegistryKind, _: &Identifier) -> bool {
        false
    }
    fn has_tag(&self, _: kinds::RegistryKind, _: &Identifier) -> bool {
        false
    }
    fn has_row_tag(&self, _: crate::rows::RowRegistry, _: &Identifier) -> bool {
        false
    }
    fn has_param_set(&self, _: &Identifier) -> bool {
        false
    }
    fn registered(&self) -> Option<&dyn bind::LootRegistry> {
        None
    }
}

/// The generation of no named values, shared by every `LootData` that has not been prepared.
pub fn default_generation() -> Arc<bind::LootGeneration> {
    static EMPTY: OnceLock<Arc<bind::LootGeneration>> = OnceLock::new();
    Arc::clone(EMPTY.get_or_init(|| {
        let bound = bind::LootGeneration::bind(&bind::NamedValues::default(), &EmptySources);
        Arc::new(bound.unwrap_or_else(|error| unreachable!("an empty generation binds: {error}")))
    }))
}

/// The most a table's read of an enchantment level counts as, so a mod's answer cannot drive unbounded loops.
pub const MAX_LOOT_LEVEL: i32 = 1024;
/// The item a recipe's `result` names: a stack's `id` or a bare item id, None for anything else.
pub fn recipe_result_id(result: &Value) -> Option<&str> {
    match result {
        Value::String(id) => Some(id),
        Value::Object(fields) => fields.get("id")?.as_str(),
        _ => None,
    }
}
/// `CustomDataPredicate`: whether the SNBT or JSON `pattern` is a typed subset of the stack's custom data.
pub fn custom_data_matches(pattern: &Value, data: Option<&sunrise_core::nbt::Compound>) -> bool {
    let Some(Tag::Compound(pattern)) = nbt_predicate_tag(pattern) else {
        return false;
    };
    let empty = sunrise_core::nbt::Compound::new();
    let data = data.unwrap_or(&empty);
    pattern
        .iter()
        .all(|(k, v)| sunrise_core::nbt::compare_nbt(v, data.get(k)))
}
/// A tag written in a data pack's JSON: SNBT text read whole, or JSON converted as `JsonOps.convertTo(NbtOps)` does.
pub fn nbt_predicate_tag(value: &Value) -> Option<Tag> {
    match value {
        Value::String(text) => {
            let (tag, used) = sunrise_core::nbt::parse_snbt(text).ok()?;
            sunrise_core::java_string::java_trim(&text[used..])
                .is_empty()
                .then_some(tag)
        }
        _ => json_tag(value),
    }
}
fn json_tag(value: &Value) -> Option<Tag> {
    Some(match value {
        Value::Null => return None,
        Value::Bool(b) => Tag::Byte(i8::from(*b)),
        Value::String(s) => Tag::String(s.as_str().into()),
        Value::Number(n) => {
            let whole = n.as_i64().or_else(|| {
                let d = n.as_f64()?;
                (d.fract() == 0.0 && d >= i64::MIN as f64 && d < i64::MAX as f64)
                    .then_some(d as i64)
            });
            match whole {
                Some(l) if i8::try_from(l).is_ok() => Tag::Byte(l as i8),
                Some(l) if i16::try_from(l).is_ok() => Tag::Short(l as i16),
                Some(l) if i32::try_from(l).is_ok() => Tag::Int(l as i32),
                Some(l) => Tag::Long(l),
                None => {
                    let d = n.as_f64()?;
                    if f64::from(d as f32) == d {
                        Tag::Float((d as f32).to_bits())
                    } else {
                        Tag::Double(d.to_bits())
                    }
                }
            }
        }
        Value::Array(items) => Tag::List(items.iter().map(json_tag).collect::<Option<_>>()?),
        Value::Object(map) => Tag::Compound(
            map.iter()
                .map(|(k, v)| Some((k.as_str().into(), json_tag(v)?)))
                .collect::<Option<_>>()?,
        ),
    })
}

#[path = "loot_conditions.rs"]
mod loot_conditions;
use loot_conditions::overlay_map;
#[path = "loot_copy.rs"]
pub mod copy;
#[path = "loot_item_predicates.rs"]
pub mod item_predicates;
mod predicates;
pub use predicates::load_predicates;

/// Loot tables by id, each kept as JSON text and read into a [`Value`] the first time it is rolled.
#[derive(Debug, Default)]
pub struct LootTables(BTreeMap<String, LazyJson>);
impl LootTables {
    /// The table `id`.
    pub fn get(&self, id: &str) -> Option<&Value> {
        self.0.get(id).map(LazyJson::get)
    }
    pub fn contains_key(&self, id: &str) -> bool {
        self.0.contains_key(id)
    }
    /// The tables' IDs in lexical order.
    pub fn ids(&self) -> impl Iterator<Item = &str> {
        self.0.keys().map(String::as_str)
    }
    pub fn len(&self) -> usize {
        self.0.len()
    }
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}
/// Each table kept as its JSON, the last of an id winning as in a map.
impl FromIterator<(String, Value)> for LootTables {
    fn from_iter<I: IntoIterator<Item = (String, Value)>>(tables: I) -> Self {
        Self(
            tables
                .into_iter()
                .map(|(id, table)| (id, LazyJson::new(&table)))
                .collect(),
        )
    }
}
impl std::ops::Index<&str> for LootTables {
    type Output = Value;
    /// As a map indexes: panics on a missing table.
    fn index(&self, id: &str) -> &Value {
        self.get(id).unwrap_or_else(|| panic!("no loot table {id}"))
    }
}

/// The loot tables of every namespace in `root`'s `data/` with `overlay`'s over them, shared while one is alive.
pub fn shared_tables(root: &Path, overlay: &PackOverlay) -> io::Result<Arc<LootTables>> {
    static LOADED: Mutex<Vec<(u64, Weak<LootTables>)>> = Mutex::new(Vec::new());
    let key = {
        use std::hash::{DefaultHasher, Hash, Hasher};
        let mut hasher = DefaultHasher::new();
        root.hash(&mut hasher);
        overlay.conditions.hash(&mut hasher);
        let data = root.join("data");
        let mut namespaces: Vec<_> = fs::read_dir(&data)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .collect();
        namespaces.sort();
        for namespace in namespaces {
            hash_files(&namespace.join("loot_table"), &mut hasher);
        }
        overlay
            .kind("loot_table")
            .for_each(|file| file.hash(&mut hasher));
        hasher.finish()
    };
    let held = |loaded: &mut Vec<(u64, Weak<LootTables>)>| {
        loaded.retain(|(_, tables)| tables.strong_count() > 0);
        loaded
            .iter()
            .find(|(k, _)| *k == key)
            .and_then(|(_, tables)| tables.upgrade())
    };
    if let Some(tables) = held(&mut LOADED.lock().unwrap_or_else(|e| e.into_inner())) {
        return Ok(tables);
    }
    let tables = load_resources::load_ordered_kind(root, overlay, "loot_table")?;
    let registry = std::cell::OnceCell::new();
    refuse(refused_entries("loot table", &tables, |value| {
        component_validation::validate_loot_table_with(
            value,
            &registry,
            &crate::native_load_hooks::loot_registry,
        )
    }))?;
    let tables: LootTables = tables.into_iter().collect();
    let mut loaded = LOADED.lock().unwrap_or_else(|e| e.into_inner());
    // Another thread may have loaded the same tables meanwhile: keep one.
    if let Some(tables) = held(&mut loaded) {
        return Ok(tables);
    }
    let tables = Arc::new(tables);
    loaded.push((key, Arc::downgrade(&tables)));
    Ok(tables)
}

/// A native mod's hook point: called once per loot table in id order with its JSON after the data packs', where a table without pools or a `random_sequence` drops nothing.
#[inline(never)]
pub fn native_loot_table_load(context: &LoadContext, id: &str, table: &mut Value) {
    crate::native_load_hooks::loot_table_load(context, id, table);
}

#[path = "loot/load_resources.rs"]
mod load_resources;
use load_resources::{hash_files, load_kind};

/// Selected loot resources awaiting the owning server's load hooks and binding.
pub struct LootLoadCandidate {
    data: LootData,
    enchantment_effects: Vec<(Identifier, Value)>,
}

fn named_id(kind: &str, id: &str) -> io::Result<Identifier> {
    Identifier::parse(id).map_err(|reason| {
        io::Error::new(io::ErrorKind::InvalidData, format!("{kind} {id}: {reason}"))
    })
}

impl LootLoadCandidate {
    /// Predicates selected for this generation's advancement criteria.
    pub fn predicates(&self) -> &Arc<HashMap<String, Value>> {
        self.data.predicates()
    }

    pub fn component_defaults(&self) -> &Arc<HashMap<String, Compound>> {
        self.data.component_defaults()
    }

    /// Apply native edits, let `extra` name the providers and fuels, then bind the final immutable generation.
    pub fn prepare(
        mut self,
        native: Option<&LoadContext>,
        extra: impl FnOnce(&mut bind::NamedValues),
        sources: &dyn bind::GenerationSources,
    ) -> io::Result<LootData> {
        if let Some(context) = native {
            self.data.apply_native_edits(context)?;
        }
        let mut named = bind::NamedValues::default();
        for id in self.data.tables.ids() {
            let table = self.data.tables[id].clone();
            named.insert(
                bind::NamedFamily::Table,
                &named_id("loot_table", id)?,
                table,
            );
        }
        for (family, kind, documents) in [
            (
                bind::NamedFamily::Predicate,
                "predicate",
                &*self.data.predicates,
            ),
            (
                bind::NamedFamily::Modifier,
                "item_modifier",
                &*self.data.modifiers,
            ),
            (
                bind::NamedFamily::SlotSource,
                "slot_source",
                &self.data.slot_sources,
            ),
        ] {
            for (id, document) in documents {
                named.insert(family, &named_id(kind, id)?, document.clone());
            }
        }
        for (id, effects) in &self.enchantment_effects {
            named.insert_enchantment_effects(id, effects.clone());
        }
        extra(&mut named);
        let generation = bind::LootGeneration::bind(&named, sources)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error.to_string()))?;
        let mut data = self.data;
        data.generation = Arc::new(generation);
        data.refresh_copy_requirements();
        Ok(data)
    }
}

/// The ids a data folder's registry holds, with the packs over it; `None` when it holds none.
fn registry_ids(
    root: &Path,
    overlay: &PackOverlay,
    registry: &str,
) -> io::Result<Option<HashSet<String>>> {
    let mut entries = HashMap::new();
    load_kind(&root.join("data"), registry, &mut entries)?;
    overlay_map(overlay, registry, &mut entries);
    if registry == "worldgen/biome" {
        match fs::read(root.join("worldgen/biomes.json")) {
            Ok(bytes) => {
                let bundle: FxHashMap<String, Value> = serde_json::from_slice(&bytes)?; // LOOKUP
                // ORDER-FREE: keyed insert
                for (id, value) in bundle {
                    entries.entry(id).or_insert(value);
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Ok((!entries.is_empty()).then(|| entries.into_keys().collect()))
}

impl LootData {
    /// Load tables, modifiers, predicates and tags from `data/` and bind them with `sources`; `overlay` adds a world's data packs over the resource root.
    pub fn load(
        root: &Path,
        overlay: &PackOverlay,
        defaults: &crate::item_defaults::ItemDefaults,
        extra: impl FnOnce(&mut bind::NamedValues),
        sources: &dyn bind::GenerationSources,
    ) -> io::Result<Self> {
        Self::load_candidate(root, overlay, defaults, None, &[])?.prepare(None, extra, sources)
    }

    /// Read the server's loot resources while the other dependent registries are staged; the owner prepares the candidate before it can be rolled.
    pub fn load_candidate_with_damage(
        root: &Path,
        overlay: &PackOverlay,
        defaults: &crate::item_defaults::ItemDefaults,
        damage: &crate::damage_source::Catalog,
        bound_tags: &[(&str, &RegistryTags)],
    ) -> io::Result<LootLoadCandidate> {
        Self::load_candidate(root, overlay, defaults, Some(damage), bound_tags)
    }

    fn load_candidate(
        root: &Path,
        overlay: &PackOverlay,
        defaults: &crate::item_defaults::ItemDefaults,
        damage: Option<&crate::damage_source::Catalog>,
        bound_tags: &[(&str, &RegistryTags)],
    ) -> io::Result<LootLoadCandidate> {
        let all = root.join("data");
        let tables = shared_tables(root, overlay)?;
        let modifiers = load_resources::load_ordered_kind(root, overlay, "item_modifier")?;
        let predicates = load_predicates(root, overlay)?;
        let slot_sources = types::load_files(root, overlay, "slot_source", |bytes| {
            serde_json::from_slice(bytes)
        })?;
        let registry = std::cell::OnceCell::new();
        let mut refused = refused_entries("item modifier", &modifiers, |value| {
            component_validation::validate_item_modifier_with(
                value,
                &registry,
                &crate::native_load_hooks::loot_registry,
            )
        });
        refused.extend(refused_entries(
            "predicate",
            &predicates,
            validate_typed_loot_condition,
        ));
        refused.extend(refused_entries(
            "slot source",
            &slot_sources,
            validate_slot_source,
        ));
        refuse(refused)?;
        let mut raw_enchantments = HashMap::new();
        load_kind(&all, "enchantment", &mut raw_enchantments)?;
        overlay_map(overlay, "enchantment", &mut raw_enchantments);
        let enchantment_effects = raw_enchantments
            .iter()
            .map(|(name, enchantment)| {
                let effects = enchantment
                    .get("effects")
                    .cloned()
                    .unwrap_or_else(|| Value::Object(Default::default()));
                Ok((named_id("enchantment", name)?, effects))
            })
            .collect::<io::Result<Vec<_>>>()?;
        let builtin = crate::tag_layers::builtin_ids(root)?;
        let biomes = registry_ids(root, overlay, "worldgen/biome")?;
        let instruments = registry_ids(root, overlay, "instrument")?;
        let standalone_damage;
        let damage = match damage {
            Some(damage) => damage,
            None => {
                standalone_damage = if root.join("damage-catalog.json").try_exists()? {
                    crate::damage_source::Catalog::load(root, overlay)?
                } else {
                    crate::damage_source::Catalog::default().with_packs(root, overlay)?
                };
                &standalone_damage
            }
        };
        let mut tags = HashMap::from([(
            "damage_type".to_owned(),
            damage
                .tags()
                .map(|tag| {
                    (
                        tag.to_owned(),
                        damage.tag_members(tag).map(str::to_owned).collect(),
                    )
                })
                .collect(),
        )]);
        tags.extend(
            bound_tags
                .iter()
                .map(|(kind, tags)| ((*kind).to_owned(), (*tags).clone())),
        );
        for registry in [
            "item",
            "block",
            "fluid",
            "enchantment",
            "instrument",
            "entity_type",
            "predicate",
            "item_modifier",
            "loot_table",
            "worldgen/biome",
        ] {
            if tags.contains_key(registry) {
                continue;
            }
            let raw = crate::tag_layers::layers(root, registry, overlay)?;
            if matches!(registry, "predicate" | "item_modifier") {
                loot_tags::check_cycles(registry, &raw)?;
            }
            let builtin_member =
                |id: &str| builtin.get(registry).is_none_or(|ids| ids.contains(id));
            let contains = |id: &str| match registry {
                "item" => defaults.entries().contains_key(id),
                "block" => builtin.get(registry).is_some_and(|ids| ids.contains(id)),
                "fluid" => builtin.get(registry).map_or_else(
                    || crate::fluid::FluidKind::from_name(id).is_some(),
                    |ids| ids.contains(id),
                ),
                "loot_table" => tables.contains_key(id),
                "predicate" => predicates.contains_key(id),
                "item_modifier" => modifiers.contains_key(id),
                "enchantment" => raw_enchantments.contains_key(id),
                "worldgen/biome" => biomes
                    .as_ref()
                    .map_or_else(|| builtin_member(id), |ids| ids.contains(id)),
                "instrument" => instruments
                    .as_ref()
                    .map_or_else(|| builtin_member(id), |ids| ids.contains(id)),
                _ => builtin_member(id),
            };
            tags.insert(
                registry.to_owned(),
                crate::tag_layers::TagLayers::bind(registry, &raw, contains),
            );
        }
        let data = Self {
            component_defaults: copy::component_defaults(defaults)
                .map_err(|reason| io::Error::new(io::ErrorKind::InvalidData, reason))?,
            tables,
            modifiers: Arc::new(modifiers),
            predicates: Arc::new(predicates),
            slot_sources,
            item_tag_names: tags.get("item").map(ItemTagNames::bind),
            tags: Arc::new(tags),
            ..Self::default()
        };
        Ok(LootLoadCandidate {
            data,
            enchantment_effects,
        })
    }

    /// Each table after the native hooks, refused when it no longer validates.
    fn apply_native_edits(&mut self, context: &LoadContext) -> io::Result<()> {
        let mut edited = Vec::with_capacity(self.tables.len());
        let registry = std::cell::OnceCell::new();
        for id in self.tables.ids() {
            let mut table = self.tables[id].clone();
            native_loot_table_load(context, id, &mut table);
            component_validation::validate_loot_table_with(
                &table,
                &registry,
                &crate::native_load_hooks::loot_registry,
            )
            .map_err(|reason| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("native loot_table {id} (type loot_table): {reason}"),
                )
            })?;
            edited.push((id.to_owned(), table));
        }
        self.tables = Arc::new(edited.into_iter().collect());
        Ok(())
    }

    /// The bound generation every evaluator rolls from.
    pub fn generation(&self) -> &bind::LootGeneration {
        &self.generation
    }

    pub fn generation_arc(&self) -> Arc<bind::LootGeneration> {
        Arc::clone(&self.generation)
    }

    pub fn table_id(&self, id: &Identifier) -> Option<tree::TableId> {
        self.generation.table_id(id)
    }

    pub fn table_ids(&self) -> impl Iterator<Item = (&str, tree::TableId)> {
        self.generation.table_ids()
    }

    /// Whether any loaded function may request an entity's full saved NBT.
    pub fn copies_entity_nbt(&self) -> bool {
        self.copies_entity_nbt
    }
    /// The primary-item answers resolved for this enchantment registry snapshot.
    pub fn primary_answers(&self) -> &crate::enchantment_answers::AnswerTable {
        &self.primary_answers
    }
    /// The support answers resolved for this enchantment registry snapshot.
    pub fn support_answers(&self) -> &crate::enchantment_answers::AnswerTable {
        &self.support_answers
    }

    /// Attach prepared instances to this private, not-yet-published snapshot.
    pub fn set_global_modifiers(&mut self, modifiers: Arc<global_modifiers::GlobalLootModifiers>) {
        self.global_modifiers = modifiers;
    }
    pub fn global_modifiers(&self) -> &Arc<global_modifiers::GlobalLootModifiers> {
        &self.global_modifiers
    }

    pub fn predicates(&self) -> &Arc<HashMap<String, Value>> {
        &self.predicates
    }

    pub fn item_modifiers(&self) -> &HashMap<String, Value> {
        &self.modifiers
    }

    pub fn slot_sources(&self) -> &HashMap<String, Value> {
        &self.slot_sources
    }

    /// The table snapshot used by this loot data.
    pub fn tables(&self) -> &Arc<LootTables> {
        &self.tables
    }

    pub fn has_table(&self, table: &str) -> bool {
        self.tables.contains_key(table)
    }
    /// The table's `random_sequence` (where `getRandomItems` draws from).
    pub fn random_sequence(&self, id: &str) -> Option<&str> {
        let table = self.generation.table_id(&Identifier::parse(id).ok()?)?;
        self.generation
            .table(table)
            .random_sequence()
            .map(Identifier::as_str)
    }
    /// An item's `max_stack_size` default component, 64 when it has none.
    pub fn max_stack(&self, item: &str) -> i32 {
        self.component_defaults
            .get(item)
            .and_then(|components| components.get_str("minecraft:max_stack_size"))
            .and_then(sunrise_core::nbt::numeric_int)
            .unwrap_or(64)
    }
    /// Whether a registry tag (`entity_type`, `damage_type`, `item`...) holds `id`.
    pub fn in_tag(&self, registry: &str, tag: &str, id: &str) -> bool {
        LootTags::contains(self, registry, tag, id)
    }
}

#[cfg(test)]
#[path = "recipe_result_tests.rs"]
mod recipe_result_tests;
