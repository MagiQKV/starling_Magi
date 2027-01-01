//! Data-driven enchantments (`data/minecraft/enchantment/*.json`): the
//! registry, ordered enchantment tags, `EnchantmentHelper` selection and cost
//! rules used by the enchanting table, display names, and evaluation of the
//! value/attribute effect components (`LevelBasedValue`, `EnchantmentValueEffect`
//! and the loot-condition subset that enchantment requirements use).
mod holder_sets;
mod providers;
use crate::item_data::{CodecBool, Levels};
use crate::items::{ItemStack, Items};
pub use holder_sets::HolderSetBinding;
pub use providers::{EnchantmentProvider, EnchantmentSet};
use serde_json::Value;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::Path,
    sync::Arc,
};
use sunrise_core::equipment_slot::EquipmentSlot;
use sunrise_core::fast_hash::{FxHashMap, FxHashSet};
use sunrise_core::geometry::Vec3;
use sunrise_core::identifier::Identifier;
use sunrise_core::nbt::{Compound, Tag};
use sunrise_core::position::BlockPos;
use sunrise_core::random::RandomSource;
use sunrise_world::enchant_values::{
    self, BoundJsonCondition, BoundJsonLevelValue, BoundJsonValueEffect, EnchantValueError,
    EnchantmentConditionExtra, EnchantmentEntityExtra,
};
use sunrise_world::loot::access::{
    BlockFacts, BlockPropertyKind, ClockLayout, ClockValues, DamageFacts, EffectFacts,
    EntityFlagFacts, EntityKindFacts, EnvAttr, EnvValue, HolderSetRef, LevelFacts,
    LootBlockDefinition, LootCx, LootEffects, LootEffectsRead, LootEntityFacts, LootEntityReads,
    LootError, LootFacts, LootItems, LootLevelReads, LootNbtRead, LootOps, LootParam,
    LootRegistries, LootRootModifier, LootSlotSource, MapId, MapSpec, ParamSet, SlotRange,
    WeatherFacts,
};
use sunrise_world::loot::bind::{GenerationSources, LootRegistry};
use sunrise_world::loot::kinds::{EntityTarget, RegistryKind};
use sunrise_world::loot::{LootAbilityTool, LootStackAccess, LootStackEditAccess, LootToolAccess};
use sunrise_world::rows::{
    BlockRow, DamageTypeRow, EntityTypeRow, ItemRow, RegistryRows, RowRegistry,
};

impl Items {
    /// Vanilla's enchantment-provider tag gives 1.0; non-members give 0.0.
    /// Parts may override this answer; tag membership is not a separate particle-provider test.
    pub fn default_enchant_power(&self, block: &str) -> f32 {
        if self.block_in_tag("minecraft:enchantment_power_provider", block) {
            1.0
        } else {
            0.0
        }
    }
}

use mod_vocab::__private::{
    BorrowedRandom, BoundEnchantmentEntityEffect, BoundEnchantmentValueEffect,
    EnchantmentEffectRegistry, builtin_enchantment_entity_kind, builtin_enchantment_value_kind,
};

static EFFECT_TYPES: std::sync::OnceLock<EnchantmentEffectRegistry> = std::sync::OnceLock::new();

/// Freeze the two effect type registries before loading any enchantment definitions.
pub fn install_effect_types(types: EnchantmentEffectRegistry) {
    assert!(
        EFFECT_TYPES.set(types).is_ok(),
        "enchantment effect types already registered"
    );
}

const VALUE_LISTS: &[&str] = &[
    "minecraft:damage_protection",
    "minecraft:damage",
    "minecraft:smash_damage_per_fallen_block",
    "minecraft:knockback",
    "minecraft:armor_effectiveness",
    "minecraft:item_damage",
    "minecraft:equipment_drops",
    "minecraft:ammo_use",
    "minecraft:projectile_piercing",
    "minecraft:projectile_spread",
    "minecraft:projectile_count",
    "minecraft:trident_return_acceleration",
    "minecraft:fishing_time_reduction",
    "minecraft:fishing_luck_bonus",
    "minecraft:block_experience",
    "minecraft:mob_experience",
    "minecraft:repair_with_xp",
];
const SINGLE_VALUES: &[&str] = &[
    "minecraft:crossbow_charge_time",
    "minecraft:trident_spin_attack_strength",
];
const ENTITY_LISTS: &[&str] = &[
    "minecraft:post_attack",
    "minecraft:post_piercing_attack",
    "minecraft:hit_block",
    "minecraft:tick",
    "minecraft:projectile_spawned",
];

#[derive(Clone)]
enum ValueEffect {
    Builtin(BoundJsonValueEffect),
    AllOf(Vec<Self>),
    Native(BoundEnchantmentValueEffect),
}

/// One decoded entity-effect node, including ordered composition.
#[derive(Clone)]
pub enum EntityEffect {
    /// An engine effect and its data.
    Builtin(Value),
    /// Consecutive child effects on the same target.
    AllOf(Vec<Self>),
    /// A native codec's bound behavior.
    Native(BoundEnchantmentEntityEffect),
}

fn effect_kind(effect: &Value) -> Result<std::borrow::Cow<'_, str>, String> {
    let kind = effect["type"]
        .as_str()
        .ok_or("enchantment effect is missing its type")?;
    Ok(if kind.contains(':') {
        kind.into()
    } else {
        format!("minecraft:{kind}").into()
    })
}

fn effect_children(effect: &Value) -> Result<&[Value], String> {
    effect["effects"]
        .as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| "all_of.effects must be a list".into())
}

impl ValueEffect {
    fn decode(
        effect: &Value,
        types: &EnchantmentEffectRegistry,
        sources: &dyn GenerationSources,
    ) -> Result<Self, String> {
        let kind = effect_kind(effect)?;
        match kind.as_ref() {
            "minecraft:all_of" => effect_children(effect)?
                .iter()
                .map(|child| Self::decode(child, types, sources))
                .collect::<Result<_, _>>()
                .map(Self::AllOf),
            kind if builtin_enchantment_value_kind(kind) => {
                BoundJsonValueEffect::try_bind_with(effect, sources)
                    .map(Self::Builtin)
                    .map_err(|error| error.to_string())
            }
            kind => types.decode_value(kind, effect).map(Self::Native),
        }
    }

    fn process<R: RandomSource>(&self, level: u32, random: &mut R, value: f32) -> f32 {
        match self {
            Self::Builtin(effect) => {
                effect
                    .try_process(level, random, value)
                    .unwrap_or_else(|error| {
                        log::warn!("enchantment value effect refused: {error}");
                        value
                    })
            }
            Self::AllOf(nodes) => nodes
                .iter()
                .fold(value, |value, node| node.process(level, random, value)),
            Self::Native(effect) => effect.process(level, &mut BorrowedRandom(random), value),
        }
    }
}

impl EntityEffect {
    /// Test only engine-owned payloads; native fields were validated by their codec.
    pub fn all_builtins_match(&self, predicate: fn(&Value) -> bool) -> bool {
        match self {
            Self::Builtin(effect) => predicate(effect),
            Self::AllOf(effects) => effects
                .iter()
                .all(|effect| effect.all_builtins_match(predicate)),
            Self::Native(_) => true,
        }
    }

    fn decode(effect: &Value, types: &EnchantmentEffectRegistry) -> Result<Self, String> {
        let kind = effect_kind(effect)?;
        match kind.as_ref() {
            "minecraft:all_of" => effect_children(effect)?
                .iter()
                .map(|child| Self::decode(child, types))
                .collect::<Result<_, _>>()
                .map(Self::AllOf),
            kind if builtin_enchantment_entity_kind(kind) => Ok(Self::Builtin(effect.clone())),
            kind => types.decode_entity(kind, effect).map(Self::Native),
        }
    }
}

#[derive(Clone, Default)]
struct BoundEffects {
    values: FxHashMap<&'static str, Vec<ValueEffect>>, // LOOKUP
    entities: FxHashMap<&'static str, Vec<EntityEffect>>, // LOOKUP
    /// Per `minecraft:post_attack` entry: the bound duration of an attacker-to-victim ignite.
    ignites: Vec<Option<BoundJsonLevelValue>>,
}

fn is_attacker_ignite(entry: &Value) -> bool {
    matches!(
        entry["effect"]["type"].as_str(),
        Some("minecraft:ignite" | "ignite")
    ) && entry["enchanted"] == "attacker"
        && entry["affected"] == "victim"
}

impl BoundEffects {
    fn decode(
        effects: &Value,
        types: &EnchantmentEffectRegistry,
        sources: &dyn GenerationSources,
    ) -> Result<Self, String> {
        let entries = |component: &str| -> Result<&[Value], String> {
            effects[component]
                .as_array()
                .map(Vec::as_slice)
                .ok_or_else(|| format!("{component} expects a list of effects"))
        };
        let mut bound = Self::default();
        for &component in VALUE_LISTS {
            if effects.get(component).is_some() {
                let nodes = entries(component)?
                    .iter()
                    .map(|entry| ValueEffect::decode(&entry["effect"], types, sources))
                    .collect::<Result<_, _>>()
                    .map_err(|err| format!("{component}: {err}"))?;
                bound.values.insert(component, nodes);
            }
        }
        for &component in SINGLE_VALUES {
            if let Some(effect) = effects.get(component) {
                let effect = ValueEffect::decode(effect, types, sources)
                    .map_err(|err| format!("{component}: {err}"))?;
                bound.values.insert(component, vec![effect]);
            }
        }
        for &component in ENTITY_LISTS {
            if effects.get(component).is_some() {
                let nodes = entries(component)?
                    .iter()
                    .map(|entry| EntityEffect::decode(&entry["effect"], types))
                    .collect::<Result<_, _>>()
                    .map_err(|err| format!("{component}: {err}"))?;
                bound.entities.insert(component, nodes);
            }
        }
        bound.ignites = effects["minecraft:post_attack"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|entry| {
                is_attacker_ignite(entry)
                    .then(|| {
                        BoundJsonLevelValue::try_bind_with(&entry["effect"]["duration"], sources)
                            .map_err(|error| format!("minecraft:post_attack: {error}"))
                    })
                    .transpose()
            })
            .collect::<Result<_, _>>()?;
        Ok(bound)
    }
}

/// `Enchantment.Cost`: base + per_level_above_first * (level - 1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cost {
    pub base: i32,
    pub per_level: i32,
}
impl Cost {
    fn decoded_fields(v: &Value) -> (Option<i32>, Option<i32>) {
        let int = |name| v[name].as_i64().and_then(|n| i32::try_from(n).ok());
        (int("base"), int("per_level_above_first"))
    }

    fn parse(v: &Value) -> Self {
        let (base, per_level) = Self::decoded_fields(v);
        Self {
            base: base.unwrap_or(1),
            per_level: per_level.unwrap_or(0),
        }
    }
    /// `Enchantment.Cost.calculate`: arithmetic wraps like Java `int`.
    pub fn calculate(self, level: u32) -> i32 {
        self.base
            .wrapping_add(self.per_level.wrapping_mul((level as i32).wrapping_sub(1)))
    }
}
#[derive(Clone, Debug)]
pub struct Enchantment {
    pub id: Arc<str>,
    /// The name the pinned English map gave at load: the fallback for a
    /// language that has no entry for the key below.
    pub description: String,
    /// `description`'s translation key (`enchantment.minecraft.<name>`).
    pub description_key: String,
    /// `Enchantment.description`, the definition's component as written: a translatable key
    /// with its fallback and arguments, or a literal, with its style.
    pub description_text: sunrise_game_data::text::Text,
    pub max_level: u32,
    pub weight: u32,
    pub anvil_cost: u32,
    pub min_cost: Cost,
    pub max_cost: Cost,
    /// `supported_items` / `primary_items`: item ids or `#tags`.
    pub supported: Vec<String>,
    pub primary: Option<Vec<String>>,
    pub exclusive: FxHashSet<Arc<str>>, // LOOKUP
    pub slots: Vec<String>,
    pub effects: Value,
}
/// Item components the enchanting, anvil and smithing rules read.
#[derive(Clone, Debug, Default)]
pub struct ItemProps {
    /// `minecraft:enchantable.value`.
    pub enchantable: u32,
    /// `minecraft:repairable.items` (ids or a `#tag`).
    pub repairable: Vec<String>,
    /// The prototype override; absence differs from an explicit false.
    pub glint: Option<bool>,
    pub rarity: String,
    /// `minecraft:provides_trim_material`.
    pub trim_material: Option<String>,
    /// `minecraft:brewing_fuel` present.
    pub brewing_fuel: bool,
}
#[derive(Clone, Default)]
pub struct Enchantments {
    pub list: Vec<Enchantment>,
    index: BTreeMap<Arc<str>, usize>, // ORDER: enchantment registry ids, lexical
    bound_effects: Arc<FxHashMap<Arc<str>, BoundEffects>>, // LOOKUP
    /// Enchantment tags in vanilla `HolderSet` order (nested tags expanded in place).
    pub tags: FxHashMap<String, Vec<Arc<str>>>, // LOOKUP
    pub entity_tags: Arc<HashMap<String, HashSet<String>>>,
    pub damage_tags: Arc<FxHashMap<String, FxHashSet<String>>>, // LOOKUP
    pub props: Arc<FxHashMap<Arc<str>, ItemProps>>,             // LOOKUP
    lang: Arc<FxHashMap<String, String>>,                       // LOOKUP
    /// The mods' `isPrimaryItemFor` answers resolved for this snapshot
    /// (`ItemPart::is_primary_item_for`).
    primary_answers: sunrise_world::enchantment_answers::AnswerTable,
    /// The item's support answer, resolved at install for this registry snapshot.
    support_answers: sunrise_world::enchantment_answers::AnswerTable,
    /// `minecraft:enchantment_provider` registry entries frozen for this world.
    providers: Arc<BTreeMap<String, EnchantmentProvider>>, // LOOKUP
}

fn string_list(v: &Value) -> Vec<String> {
    match v {
        Value::String(s) => vec![s.clone()],
        Value::Array(a) => a
            .iter()
            .filter_map(|e| e.as_str().map(str::to_owned))
            .collect(),
        _ => vec![],
    }
}
/// Roman numerals as in `enchantment.level.N` (falls back to the number).
pub fn level_name(level: u32) -> String {
    const NAMES: [&str; 10] = ["I", "II", "III", "IV", "V", "VI", "VII", "VIII", "IX", "X"];
    NAMES
        .get(level.wrapping_sub(1) as usize)
        .map_or_else(|| level.to_string(), |s| (*s).to_owned())
}

/// `Enchantment.getFullname`: append the level unless both it and the holder's maximum are one.
pub fn format_full_name(
    mut description: String,
    level: u32,
    max_level: u32,
    suffix: impl FnOnce(u32) -> String,
) -> String {
    if level != 1 || max_level != 1 {
        description.push(' ');
        description.push_str(&suffix(level));
    }
    description
}

/// Decode a winning pack definition's top-level fields for registry sync.
/// Holder sets and effect payloads are bound after the registry phase.
pub fn decode_pack_definition(mut value: Value) -> Result<Value, String> {
    let fields = value
        .as_object_mut()
        .ok_or("expected an enchantment object")?;
    for (name, range) in [
        ("max_level", 1..=255),
        ("weight", 1..=1024),
        ("anvil_cost", 0..=i64::from(i32::MAX)),
    ] {
        let n = fields
            .get(name)
            .and_then(Value::as_i64)
            .filter(|n| range.contains(n))
            .ok_or_else(|| format!("{name} must be an integer in {range:?}"))?;
        fields.insert(name.into(), Value::from(n));
    }
    for name in ["min_cost", "max_cost"] {
        let cost = fields
            .get(name)
            .ok_or_else(|| format!("{name} is required"))?;
        let (base, per_level) = Cost::decoded_fields(cost);
        let cost = Cost {
            base: base.ok_or_else(|| format!("{name}.base must be an integer"))?,
            per_level: per_level
                .ok_or_else(|| format!("{name}.per_level_above_first must be an integer"))?,
        };
        fields.insert(
            name.into(),
            serde_json::json!({"base": cost.base,"per_level_above_first": cost.per_level}),
        );
    }
    for name in ["supported_items", "primary_items", "exclusive_set"] {
        match fields.get(name) {
            Some(Value::String(_) | Value::Array(_) | Value::Object(_)) => {}
            None | Some(Value::Null) if name != "supported_items" => {
                fields.remove(name);
            }
            _ => return Err(format!("{name} must be a holder set")),
        }
    }
    let slots = fields
        .get("slots")
        .and_then(Value::as_array)
        .ok_or("slots must be a list of equipment slot groups")?;
    for slot in slots {
        if !matches!(
            slot.as_str(),
            Some(
                "any"
                    | "mainhand"
                    | "offhand"
                    | "hand"
                    | "feet"
                    | "legs"
                    | "chest"
                    | "head"
                    | "armor"
                    | "body"
                    | "saddle"
            )
        ) {
            return Err("slots must contain equipment slot groups".into());
        }
    }
    match fields.get("effects") {
        Some(Value::Null) => {
            fields.remove("effects");
        }
        Some(Value::Object(_)) | None => {}
        _ => return Err("effects must be a component map".into()),
    }
    fields.retain(|name, _| {
        matches!(
            name.as_str(),
            "description"
                | "max_level"
                | "weight"
                | "anvil_cost"
                | "min_cost"
                | "max_cost"
                | "supported_items"
                | "primary_items"
                | "exclusive_set"
                | "slots"
                | "effects"
        )
    });
    Ok(value)
}

impl Enchantment {
    /// Whether `Enchantment.matchingSlot` admits this equipment slot.
    pub fn matches_slot(&self, slot: &str) -> bool {
        self.slots.iter().any(|group| match group.as_str() {
            "any" => true,
            "armor" => matches!(slot, "head" | "chest" | "legs" | "feet" | "body"),
            "hand" => matches!(slot, "mainhand" | "offhand"),
            group => group == slot,
        })
    }
}

/// One registry entry from its definition (`Enchantment.DIRECT_CODEC`).
fn parse_entry(
    id: &str,
    v: &Value,
    tags: &FxHashMap<String, Vec<Arc<str>>>, // LOOKUP
    lang: &FxHashMap<String, String>,        // LOOKUP
) -> crate::Result<Enchantment> {
    if let Some(field) = ["supported_items", "primary_items", "exclusive_set"]
        .into_iter()
        .find(|field| v[*field].is_object())
    {
        return Err(format!(
            "enchantment {id} {field}: holder-set object has no owning registry binding"
        )
        .into());
    }
    let exclusive = match &v["exclusive_set"] {
        Value::String(s) if s.starts_with('#') => tags.get(&s[1..]).cloned().unwrap_or_default(),
        other => string_list(other)
            .into_iter()
            .map(|s| Arc::from(s.as_str()))
            .collect(),
    };
    let item_holders = |value| {
        string_list(value)
            .iter()
            .map(|holder| sunrise_world::enchantment_answers::canonical_item_holder(holder))
            .collect()
    };
    let key = v["description"]["translate"].as_str().unwrap_or("");
    Ok(Enchantment {
        id: Arc::from(id),
        description: lang.get(key).cloned().unwrap_or_else(|| {
            // A data pack's entry may name itself with a literal component
            // rather than a translation key.
            if key.is_empty() && !v["description"].is_null() {
                sunrise_game_data::scoreboard::comp_text(&v["description"]).plain()
            } else {
                id.trim_start_matches("minecraft:").replace('_', " ")
            }
        }),
        description_key: key.to_owned(),
        description_text: if v["description"].is_null() {
            sunrise_game_data::text::Text::literal(id)
        } else {
            sunrise_game_data::scoreboard::comp_text(&v["description"])
        },
        max_level: v["max_level"].as_u64().unwrap_or(1) as u32,
        weight: v["weight"].as_u64().unwrap_or(1) as u32,
        anvil_cost: v["anvil_cost"].as_u64().unwrap_or(0) as u32,
        min_cost: Cost::parse(&v["min_cost"]),
        max_cost: Cost::parse(&v["max_cost"]),
        supported: item_holders(&v["supported_items"]),
        primary: v.get("primary_items").map(item_holders),
        // ORDER-FREE: a Vec of ids collected into a set, which is only tested for membership
        exclusive: exclusive.into_iter().collect(),
        slots: string_list(&v["slots"]),
        effects: v["effects"].clone(),
    })
}

/// A composed root's folder (its own `data/` layout) of content mods' enchantments, read only by [`Enchantments::load`].
pub const ROOT_ONLY_REGISTRIES: &str = "sunrise-root-only-registries";

/// A root-only file that hides the root's own entry: a condition-false override.
pub const ROOT_ONLY_TOMBSTONE: &[u8] = b"null";

impl Enchantments {
    /// Use the same frozen registry and resolved tags as player damage.
    pub fn bind_damage_catalog(&mut self, catalog: &sunrise_world::damage_source::Catalog) {
        self.damage_tags = Arc::new(
            catalog
                .tags()
                .map(|tag| {
                    (
                        tag.to_owned(),
                        catalog.tag_members(tag).map(str::to_owned).collect(),
                    )
                })
                .collect(),
        );
    }
    /// Load a root alone: no pack stack holds the content mods' entries here, so they come from [`ROOT_ONLY_REGISTRIES`].
    pub fn load(
        root: &Path,
        defaults: &sunrise_world::item_defaults::ItemDefaults,
    ) -> crate::Result<Self> {
        let overlay = &sunrise_world::loot::PackOverlay::NONE;
        let mut files = Self::definition_files(root, overlay);
        let layer = root.join(ROOT_ONLY_REGISTRIES);
        for (id, bytes) in sunrise_world::damage_source::resource_files(&layer, "enchantment")? {
            if bytes == ROOT_ONLY_TOMBSTONE {
                files.remove(&id);
            } else if let Some(value) =
                sunrise_world::json_folder::enchantment_definition(&bytes, &layer.join(&id))
            {
                files.insert(id, value);
            }
        }
        Self::from_definitions(root, overlay, defaults, files)?.with_entity_tags(root, overlay)
    }
    /// `RegistryDataLoader.load`: load from a resource root; `overlay` (world-pack content
    /// files) overrides definitions and joins enchantment tags in pack order, a
    /// `replace` file dropping the lower sources' (`TagLoader.load`).
    pub fn load_with(
        root: &Path,
        overlay: &sunrise_world::loot::PackOverlay,
        defaults: &sunrise_world::item_defaults::ItemDefaults,
    ) -> crate::Result<Self> {
        Self::load_definitions(root, overlay, defaults)?.with_entity_tags(root, overlay)
    }

    fn with_entity_tags(
        mut self,
        root: &Path,
        overlay: &sunrise_world::loot::PackOverlay,
    ) -> crate::Result<Self> {
        use crate::items::ingredient_defaults::{LoadEntityTags, component_tables};
        let (_, tags) = component_tables(root, overlay, LoadEntityTags::Prepared)?;
        self.entity_tags = tags.members().clone();
        Ok(self)
    }

    pub(crate) fn load_definitions(
        root: &Path,
        overlay: &sunrise_world::loot::PackOverlay,
        defaults: &sunrise_world::item_defaults::ItemDefaults,
    ) -> crate::Result<Self> {
        let files = Self::definition_files(root, overlay);
        Self::from_definitions(root, overlay, defaults, files)
    }

    fn definition_files(
        root: &Path,
        overlay: &sunrise_world::loot::PackOverlay,
    ) -> BTreeMap<String, Value> {
        crate::items::data_files(root, "enchantment", overlay)
            .into_iter()
            .collect()
    }

    fn from_definitions(
        root: &Path,
        overlay: &sunrise_world::loot::PackOverlay,
        defaults: &sunrise_world::item_defaults::ItemDefaults,
        mut files: BTreeMap<String, Value>, // ORDER: RegistryDataLoader enchantment entries, sorted by id
    ) -> crate::Result<Self> {
        if files.values().any(HolderSetBinding::needed) {
            let binding =
                HolderSetBinding::load(root, overlay, defaults, files.keys().cloned().collect())?;
            for (id, value) in &mut files {
                binding.bind(id, value)?;
            }
        }
        let mut enchantments = Self::load_selected(
            root,
            overlay,
            defaults,
            files.iter().map(|(id, value)| (id.as_str(), value)),
        )?;
        enchantments.install_providers(providers::load_from_resources(root, overlay)?);
        Ok(enchantments)
    }

    /// Assemble gameplay behavior from the selected, holder-bound definitions in id order.
    pub fn load_selected<'a>(
        root: &Path,
        overlay: &sunrise_world::loot::PackOverlay,
        defaults: &sunrise_world::item_defaults::ItemDefaults,
        files: impl IntoIterator<Item = (&'a str, &'a Value)>,
    ) -> crate::Result<Self> {
        let files: Vec<_> = files.into_iter().collect();
        let admitted: FxHashSet<_> = files.iter().map(|&(id, _)| id).collect(); // LOOKUP
        // LOOKUP
        let tags: FxHashMap<String, Vec<Arc<str>>> =
            sunrise_world::tag_layers::load(root, "enchantment", overlay, |id| {
                admitted.contains(id)
            })?
            .into_iter()
            .map(|(name, ids)| (name, ids.into_iter().map(Arc::from).collect()))
            .collect();
        // LOOKUP
        let damage_tags: FxHashMap<String, FxHashSet<String>> =
            match sunrise_world::damage_source::Catalog::load(root, overlay) {
                Ok(catalog) => catalog
                    .tags()
                    .map(|tag| {
                        (
                            tag.to_owned(),
                            catalog.tag_members(tag).map(str::to_owned).collect(),
                        )
                    })
                    .collect(),
                // Small tools/fixtures may not carry the prepared catalog.
                Err(_) => crate::items::load_tags(root, "damage_type", overlay)?
                    .into_iter()
                    .map(|(tag, ids)| (tag, ids.into_iter().collect()))
                    .collect(),
            };
        // LOOKUP
        let lang: FxHashMap<String, String> =
            sunrise_core::prepared_files::read(&root.join("assets/minecraft/lang/en_us.json"))
                .ok()
                .and_then(|b| serde_json::from_slice::<FxHashMap<String, String>>(&b).ok())
                .unwrap_or_default()
                .into_iter()
                .filter(|(k, _)| {
                    k.starts_with("enchantment.")
                        || k.starts_with("attribute.")
                        || k.starts_with("item.modifiers.")
                        || k.starts_with("effect.")
                        || k.starts_with("item.minecraft.potion")
                        || k.starts_with("item.minecraft.splash_potion")
                        || k.starts_with("item.minecraft.lingering_potion")
                        || k.starts_with("item.minecraft.tipped_arrow")
                        || k.starts_with("item.minecraft.firework_rocket.")
                        || k.starts_with("item.minecraft.firework_star.")
                        || k.starts_with("trim_")
                        || k.starts_with("potion.")
                        || k.starts_with("container.")
                        || k.starts_with("merchant.")
                        || k.starts_with("entity.minecraft.")
                        || k.starts_with("gui.recipebook.")
                        || k.starts_with("gui.togglable_slot")
                        || k.starts_with("block.minecraft.banner.")
                        || k.starts_with("recipe.toast.")
                })
                .collect();
        // Mods' English names for their enchantments (`assets/<ns>/lang/`),
        // under vanilla's, which win a clash.
        let mut lang = lang;
        for ns in sunrise_world::json_folder::namespaces(&root.join("data"))
            .into_iter()
            .filter(|ns| ns != "minecraft")
        {
            let path = root.join("assets").join(ns).join("lang/en_us.json");
            let Some(map) = sunrise_core::prepared_files::read(&path)
                .ok()
                .and_then(|b| serde_json::from_slice::<FxHashMap<String, String>>(&b).ok())
            else {
                continue;
            };
            for (k, v) in map {
                if k.starts_with("enchantment.") {
                    lang.entry(k).or_insert(v);
                }
            }
        }
        let mut bound_effects = FxHashMap::default(); // LOOKUP
        let empty = EnchantmentEffectRegistry::default();
        let types = EFFECT_TYPES.get().unwrap_or(&empty);
        let list = files
            .into_iter()
            .map(|(id, value)| {
                let entry = parse_entry(id, value, &tags, &lang)?;
                let has_admitted = |id: &str| admitted.contains(id);
                let has_tag = |tag: &str| tags.contains_key(tag);
                let has_damage_tag = |tag: &str| damage_tags.contains_key(tag);
                let load_sources = EnchantmentLoadSources {
                    has_admitted: &has_admitted,
                    has_tag: &has_tag,
                    has_damage_tag: &has_damage_tag,
                };
                let effects = BoundEffects::decode(&entry.effects, types, &load_sources)
                    .map_err(|err| format!("enchantment {id}: {err}"))?;
                bound_effects.insert(entry.id.clone(), effects);
                Ok(entry)
            })
            .collect::<crate::Result<Vec<_>>>()?;
        let index = list
            .iter()
            .enumerate()
            .map(|(i, e)| (e.id.clone(), i))
            .collect();
        let mut props = FxHashMap::default(); // LOOKUP
        for (id, c) in defaults.entries() {
            props.insert(
                Arc::from(id.as_str()),
                ItemProps {
                    enchantable: c["minecraft:enchantable"]["value"].as_u64().unwrap_or(0) as u32,
                    repairable: string_list(&c["minecraft:repairable"]["items"]),
                    glint: c["minecraft:enchantment_glint_override"].codec_bool(),
                    rarity: c["minecraft:rarity"]
                        .as_str()
                        .unwrap_or("common")
                        .to_owned(),
                    trim_material: c["minecraft:provides_trim_material"]
                        .as_str()
                        .map(str::to_owned),
                    brewing_fuel: c.get("minecraft:brewing_fuel").is_some(),
                },
            );
        }
        Ok(Self {
            list,
            index,
            bound_effects: Arc::new(bound_effects),
            tags,
            entity_tags: Default::default(),
            damage_tags: Arc::new(damage_tags),
            props: Arc::new(props),
            lang: Arc::new(lang),
            primary_answers: Default::default(),
            support_answers: Default::default(),
            providers: Arc::default(),
        })
    }
    /// Replace the `minecraft:enchantment_provider` table for this snapshot.
    pub fn install_providers(&mut self, providers: BTreeMap<String, EnchantmentProvider>) {
        self.providers = Arc::new(providers);
    }
    /// Look up one `minecraft:enchantment_provider` by canonical id.
    pub fn provider(&self, id: &str) -> Option<&EnchantmentProvider> {
        self.providers.get(id)
    }
    /// `EnchantmentHelper.enchantItemFromProvider`: look up `provider_id` in
    /// the `minecraft:enchantment_provider` registry and compute the
    /// `(enchantment, level)` upgrades for `stack`. Returns empty (drawing
    /// nothing from `random`) if the provider is not registered.
    pub fn enchant_from_provider<R: RandomSource>(
        &self,
        provider_id: &str,
        items: &Items,
        random: &mut R,
        stack: &ItemStack,
        special_multiplier: f32,
    ) -> Levels {
        let Some(provider) = self.providers.get(provider_id) else {
            return Vec::new();
        };
        provider.enchant(self, items, random, stack, special_multiplier)
    }
    /// The `isPrimaryItemFor` answers the server resolved for this snapshot when its parts
    /// installed; selection reads them.
    pub fn primary_answers(&self) -> &sunrise_world::enchantment_answers::AnswerTable {
        &self.primary_answers
    }
    /// The support answers resolved for this snapshot when its parts installed.
    pub fn support_answers(&self) -> &sunrise_world::enchantment_answers::AnswerTable {
        &self.support_answers
    }
    pub fn get(&self, id: &str) -> Option<&Enchantment> {
        self.index.get(id).map(|&i| &self.list[i])
    }
    /// The accepted registry IDs in lexical order, independent of gameplay's slot order.
    pub fn registry_ids(&self) -> impl Iterator<Item = &str> {
        self.index.keys().map(AsRef::as_ref)
    }
    /// The table a client plays a server with: this one and the server's
    /// entries it lacks (a data pack's), from the definitions the registry
    /// sync sent; `None` when there are none. The names then come from the
    /// entries' own `description`, as `Enchantment.getFullname` reads it.
    pub fn with_entries<'a>(
        &self,
        entries: impl IntoIterator<Item = (&'a str, &'a Value)>,
    ) -> crate::Result<Option<Self>> {
        let mut table = None::<Self>;
        for (id, v) in entries {
            if self.index.contains_key(id) {
                continue;
            }
            let t = table.get_or_insert_with(|| self.clone());
            // A remote definition supplies display data; only the authoritative
            // side binds and invokes its native handlers.
            let e = parse_entry(id, v, &t.tags, &t.lang)?;
            t.index.insert(e.id.clone(), t.list.len());
            t.list.push(e);
        }
        Ok(table)
    }
    /// `GenerationSources` backed by this enchantment registry and an optional item catalog.
    pub fn generation_sources<'a>(&'a self, items: Option<&'a Items>) -> EnchantmentSources<'a> {
        EnchantmentSources {
            enchantments: self,
            items,
        }
    }

    fn requirement_holds(
        &self,
        req: &Value,
        level: u32,
        ctx: &EffectContext<'_>,
        random: &mut impl RandomSource,
    ) -> bool {
        match self.condition(req, level, ctx, random) {
            Ok(held) => held,
            Err(error) => {
                log::warn!("enchantment condition refused: {error}");
                false
            }
        }
    }

    /// The longest `minecraft:ignite` the attacker's `minecraft:post_attack` effects set on the victim, in seconds.
    pub fn ignite_seconds(
        &self,
        enchants: &[(Arc<str>, u32)],
        ctx: &EffectContext<'_>,
        random: &mut impl RandomSource,
    ) -> f32 {
        let sources = self.generation_sources(ctx.items);
        let mut seconds = 0.0f32;
        for (id, level) in enchants {
            let Some(def) = self.get(id) else { continue };
            let bound = self.bound_effects.get(id);
            for (index, effect) in def.effects["minecraft:post_attack"]
                .as_array()
                .into_iter()
                .flatten()
                .enumerate()
            {
                if !is_attacker_ignite(effect)
                    || !effect
                        .get("requirements")
                        .is_none_or(|r| self.requirement_holds(r, *level, ctx, random))
                {
                    continue;
                }
                let duration = match bound.and_then(|b| b.ignites.get(index)?.as_ref()) {
                    Some(duration) => duration
                        .try_calculate(*level)
                        .map_err(EnchantValueError::from),
                    None => enchant_values::eval_json_level_value(
                        &effect["effect"]["duration"],
                        *level,
                        &sources,
                    ),
                }
                .unwrap_or_else(|error| {
                    log::warn!("ignite duration refused: {error}");
                    0.0
                });
                seconds = seconds.max(duration);
            }
        }
        seconds
    }
    pub fn tag(&self, name: &str) -> &[Arc<str>] {
        self.tags
            .get(name.trim_start_matches('#'))
            .map_or(&[], Vec::as_slice)
    }
    pub fn in_tag(&self, name: &str, id: &str) -> bool {
        self.tag(name).iter().any(|e| &**e == id)
    }
    pub fn is_curse(&self, id: &str) -> bool {
        self.in_tag("minecraft:curse", id)
    }
    pub fn translate(&self, key: &str) -> Option<&str> {
        self.lang.get(key).map(String::as_str)
    }
    pub fn props(&self, item: &str) -> Option<&ItemProps> {
        self.props.get(item)
    }
    pub fn enchantable(&self, item: &str) -> u32 {
        self.props(item).map_or(0, |p| p.enchantable)
    }
    /// `ItemStack.get(DataComponents.ENCHANTABLE)`: the stack's component,
    /// else the item's default; a removed component leaves none.
    pub fn enchantable_of(&self, stack: &ItemStack) -> u32 {
        let data = stack.data();
        if data.is_some_and(|d| d.other("!minecraft:enchantable").is_some()) {
            return 0;
        }
        if let Some(tag) = data.and_then(|d| d.other("minecraft:enchantable")) {
            return match tag.get("value") {
                Some(Tag::Byte(v)) => u32::try_from(i32::from(*v)),
                Some(Tag::Short(v)) => u32::try_from(i32::from(*v)),
                Some(Tag::Int(v)) => u32::try_from(*v),
                _ => Ok(0),
            }
            .unwrap_or(0);
        }
        self.enchantable(&stack.item)
    }
    /// Whether `item` matches an id / `#tag` list.
    pub fn item_in(items: &Items, specs: &[String], item: &str) -> bool {
        specs.iter().any(|spec| {
            crate::properties::item_matches(spec, item, |tag| items.item_in_tag(tag, item))
        })
    }
    fn supports(&self, items: &Items, e: &Enchantment, item: &str) -> bool {
        self.support_answers
            .answer(item, &e.id)
            .unwrap_or_else(|| Self::item_in(items, &e.supported, item))
    }
    /// Support for `AnvilMenu.createResult`: only the anvil treats a left-hand
    /// enchanted book as supported without an explicit part answer.
    pub fn can_enchant_in_anvil(&self, items: &Items, e: &Enchantment, item: &str) -> bool {
        if item == "minecraft:enchanted_book" {
            self.support_answers.answer(item, &e.id).unwrap_or(true)
        } else {
            self.supports(items, e, item)
        }
    }
    /// Explicit install-time support, or vanilla `Enchantment.isSupportedItem`.
    pub fn can_enchant(&self, items: &Items, id: &str, item: &str) -> bool {
        self.get(id).is_some_and(|e| self.supports(items, e, item))
    }
    /// The `isPrimaryItemFor` default: a plain book, or support before the primary tag.
    pub fn is_primary(&self, items: &Items, e: &Enchantment, item: &str) -> bool {
        item == "minecraft:book"
            || (self.supports(items, e, item)
                && e.primary
                    .as_ref()
                    .is_none_or(|p| Self::item_in(items, p, item)))
    }
    /// `Enchantment.areCompatible`.
    pub fn compatible(&self, a: &str, b: &str) -> bool {
        if a == b {
            return false;
        }
        let excl = |x: &str, y: &str| self.get(x).is_some_and(|e| e.exclusive.contains(y));
        !excl(a, b) && !excl(b, a)
    }
    /// `Enchantment.getFullname` as plain text and whether it is a curse (red).
    pub fn full_name(&self, id: &str, level: u32) -> (String, bool) {
        let language = sunrise_game_data::lang::current();
        self.full_name_in(language.as_deref(), id, level)
    }
    /// `Enchantment.getFullname` against `language`; `None` (no language loaded: a
    /// dedicated server, the probes) keeps the English names loaded above.
    pub fn full_name_in(
        &self,
        language: Option<&sunrise_game_data::lang::Language>,
        id: &str,
        level: u32,
    ) -> (String, bool) {
        let tr = |key: &str| language.and_then(|l| l.get(key).map(str::to_owned));
        let Some(e) = self.get(id) else {
            return (format!("{id} {}", level_name(level)), false);
        };
        let description = tr(&e.description_key).unwrap_or_else(|| e.description.clone());
        let name = format_full_name(description, level, e.max_level, |level| {
            let key = format!("enchantment.level.{level}");
            tr(&key)
                .or_else(|| self.lang.get(&key).cloned())
                .unwrap_or_else(|| {
                    if (1..=10).contains(&level) {
                        level_name(level)
                    } else {
                        key
                    }
                })
        });
        (name, self.is_curse(id))
    }
    /// Tooltip lines for a level list, in `#tooltip_order` then remaining order.
    pub fn tooltip(&self, levels: &[(Arc<str>, u32)]) -> Vec<(String, bool)> {
        let order = self.tag("minecraft:tooltip_order");
        let mut out = Vec::new();
        for id in order {
            if let Some((_, l)) = levels.iter().find(|(e, _)| e == id) {
                out.push(self.full_name(id, *l));
            }
        }
        for (id, l) in levels {
            if !order.contains(id) {
                out.push(self.full_name(id, *l));
            }
        }
        out
    }

    // ---- Enchanting table (EnchantmentHelper) ----

    /// `EnchantmentHelper.getEnchantmentCost`.
    pub fn enchantment_cost<R: RandomSource>(
        &self,
        random: &mut R,
        slot: usize,
        bookcases: i32,
        item: &str,
    ) -> i32 {
        self.enchantment_cost_with(random, slot, bookcases, self.enchantable(item))
    }
    /// `EnchantmentHelper.getEnchantmentCost` for a stack's own `ENCHANTABLE`.
    pub fn enchantment_cost_of<R: RandomSource>(
        &self,
        random: &mut R,
        slot: usize,
        bookcases: i32,
        stack: &ItemStack,
    ) -> i32 {
        self.enchantment_cost_with(random, slot, bookcases, self.enchantable_of(stack))
    }
    fn enchantment_cost_with<R: RandomSource>(
        &self,
        random: &mut R,
        slot: usize,
        bookcases: i32,
        enchantable: u32,
    ) -> i32 {
        if enchantable == 0 {
            return 0;
        }
        let bookcases = bookcases.min(15);
        let selected = next_int(random, 8) + 1 + (bookcases >> 1) + next_int(random, bookcases + 1);
        match slot {
            0 => (selected / 3).max(1),
            1 => selected * 2 / 3 + 1,
            _ => selected.max(bookcases * 2),
        }
    }
    /// `EnchantmentHelper.getAvailableEnchantmentResults` offers only enchantments for which
    /// the item is primary. A plain book qualifies by default; other items need support and
    /// membership in `primary_items` if present. This snapshot's `ItemPart::is_primary_item_for`
    /// answers can override that default for any item, including books ([`Self::primary_answers`]).
    pub fn available_results(
        &self,
        items: &Items,
        value: i32,
        item: &str,
        pool: &[Arc<str>],
    ) -> Vec<(Arc<str>, u32)> {
        let mut out = Vec::new();
        for id in pool {
            let Some(e) = self.get(id) else { continue };
            if !self
                .primary_answers
                .answer(item, &e.id)
                .unwrap_or_else(|| self.is_primary(items, e, item))
            {
                continue;
            }
            for level in (1..=e.max_level).rev() {
                if value >= e.min_cost.calculate(level) && value <= e.max_cost.calculate(level) {
                    out.push((e.id.clone(), level));
                    break;
                }
            }
        }
        out
    }
    /// Select enchantments using the stack's enchantable component.
    pub fn select<R: RandomSource>(
        &self,
        items: &Items,
        random: &mut R,
        stack: &ItemStack,
        cost: i32,
        pool: &[Arc<str>],
    ) -> Levels {
        self.select_with_value(
            items,
            random,
            &stack.item,
            cost,
            pool,
            self.enchantable_of(stack),
        )
    }
    /// Select with the enchantability of the stack after its component patch.
    pub fn select_with_value<R: RandomSource>(
        &self,
        items: &Items,
        random: &mut R,
        item: &str,
        cost: i32,
        pool: &[Arc<str>],
        value: u32,
    ) -> Levels {
        let Ok(value) = i32::try_from(value) else {
            return Vec::new();
        };
        enchant_values::select_enchantment(
            random,
            cost,
            value,
            |cost| {
                self.available_results(items, cost, item, pool)
                    .into_iter()
                    .map(|pick| {
                        let weight = self.get(&pick.0).map_or(0, |e| e.weight);
                        (pick, weight)
                    })
                    .collect()
            },
            |last, next| self.compatible(&last.0, &next.0),
        )
        .expect("pack enchantment weights are decoded within 1..=1024")
    }

    // ---- Effect components ----

    /// Run `component` value effects of every enchantment on `stack` over `value`.
    pub fn modify_value(
        &self,
        stack: Option<&ItemStack>,
        component: &str,
        ctx: &EffectContext<'_>,
        random: &mut impl RandomSource,
        value: f32,
    ) -> f32 {
        let Some(stack) = stack else { return value };
        let mut value = value;
        for (id, level) in stack.all_enchantments().iter() {
            value = self.modify_value_with(id, *level, component, ctx, random, value);
        }
        value
    }
    pub fn modify_value_with(
        &self,
        id: &str,
        level: u32,
        component: &str,
        ctx: &EffectContext<'_>,
        random: &mut impl RandomSource,
        mut value: f32,
    ) -> f32 {
        for (index, entry) in self.conditional_value_entries(id, component).enumerate() {
            if entry
                .get("requirements")
                .is_none_or(|req| self.requirement_holds(req, level, ctx, random))
            {
                value = self.process_value(
                    id,
                    component,
                    index,
                    &entry["effect"],
                    level,
                    random,
                    value,
                );
            }
        }
        value
    }

    fn conditional_value_entries<'a>(
        &'a self,
        id: &str,
        component: &str,
    ) -> impl Iterator<Item = &'a Value> {
        self.get(id)
            .and_then(|enchantment| enchantment.effects[component].as_array())
            .into_iter()
            .flatten()
    }

    /// Process a value node selected by its component's vanilla iteration.
    #[allow(clippy::too_many_arguments)]
    pub fn process_value(
        &self,
        id: &str,
        component: &str,
        index: usize,
        effect: &Value,
        level: u32,
        random: &mut impl RandomSource,
        value: f32,
    ) -> f32 {
        match self.value_node(id, component, index) {
            Some(node) => node.process(level, random, value),
            None => {
                let sources = self.generation_sources(None);
                enchant_values::eval_json_value_effect(effect, level, random, value, &sources)
                    .unwrap_or_else(|error| {
                        log::warn!("enchantment value effect refused: {error}");
                        value
                    })
            }
        }
    }

    fn value_node(&self, id: &str, component: &str, index: usize) -> Option<&ValueEffect> {
        self.bound_effects
            .get(id)?
            .values
            .get(component)?
            .get(index)
    }

    /// Find the effect bound for this selected definition, component and entry.
    pub fn entity_effect(&self, id: &str, component: &str, index: usize) -> Option<&EntityEffect> {
        self.bound_effects
            .get(id)?
            .entities
            .get(component)?
            .get(index)
    }

    /// Read the vanilla portions of a value component without invoking a native callback.
    pub fn preview_value(
        &self,
        stack: &ItemStack,
        component: &str,
        ctx: &EffectContext<'_>,
        random: &mut impl RandomSource,
    ) -> f32 {
        let sources = self.generation_sources(ctx.items);
        let mut value = 0.0;
        for (id, level) in stack.enchantments() {
            for entry in self.conditional_value_entries(id, component) {
                if entry
                    .get("requirements")
                    .is_none_or(|req| self.requirement_holds(req, *level, ctx, random))
                {
                    value = enchant_values::eval_json_value_effect(
                        &entry["effect"],
                        *level,
                        random,
                        value,
                        &sources,
                    )
                    .unwrap_or_else(|error| {
                        log::warn!("enchantment preview value effect refused: {error}");
                        value
                    });
                }
            }
        }
        value
    }

    /// Check requirements on the level stream and apply on the subject's own stream.
    pub fn modify_entity_value(
        &self,
        levels: &[(Arc<str>, u32)],
        component: &str,
        ctx: &EffectContext<'_>,
        level_random: &mut impl RandomSource,
        entity_random: &mut impl RandomSource,
        mut value: f32,
    ) -> f32 {
        for (id, level) in levels {
            for (index, entry) in self.conditional_value_entries(id, component).enumerate() {
                if entry
                    .get("requirements")
                    .is_none_or(|req| self.requirement_holds(req, *level, ctx, level_random))
                {
                    value = self.process_value(
                        id,
                        component,
                        index,
                        &entry["effect"],
                        *level,
                        entity_random,
                        value,
                    );
                }
            }
        }
        value
    }
    /// Chain `damage_protection` from one equipped stack in vanilla slot order.
    pub fn equipment_protection(
        &self,
        stack: &ItemStack,
        slot: &str,
        ctx: &EffectContext<'_>,
        level_random: &mut impl RandomSource,
        entity_random: &mut impl RandomSource,
        mut value: f32,
    ) -> f32 {
        for (id, level) in stack.all_enchantments().iter() {
            if self.get(id).is_some_and(|def| def.matches_slot(slot)) {
                value = self.modify_entity_value(
                    std::slice::from_ref(&(id.clone(), *level)),
                    "minecraft:damage_protection",
                    ctx,
                    level_random,
                    entity_random,
                    value,
                );
            }
        }
        value
    }

    /// `EnchantmentHelper.has`: whether `stack` has any enchantment providing
    /// `component`. It reads the stack's own component.
    pub fn has_component(&self, stack: &ItemStack, component: &str) -> bool {
        stack.enchantments().iter().any(|(id, _)| {
            self.get(id)
                .is_some_and(|e| e.effects.get(component).is_some())
        })
    }
    /// `EnchantmentHelper.has(stack, PREVENT_ARMOR_CHANGE)`: whether an enchantment on `stack`
    /// keeps it on as worn armour (Curse of Binding, or a data pack's own).
    pub fn prevents_armor_change(&self, stack: &ItemStack) -> bool {
        self.has_component(stack, "minecraft:prevent_armor_change")
    }
    /// `minecraft:attributes` contributions of `stack`: (attribute, id, amount, operation).
    pub fn attributes(&self, stack: &ItemStack) -> Vec<(String, String, f64, String)> {
        let sources = self.generation_sources(None);
        let mut out = Vec::new();
        for (id, level) in stack.all_enchantments().iter() {
            let Some(e) = self.get(id) else { continue };
            for a in e.effects["minecraft:attributes"]
                .as_array()
                .into_iter()
                .flatten()
            {
                let amount = enchant_values::eval_json_level_value(&a["amount"], *level, &sources)
                    .unwrap_or_else(|error| {
                        log::warn!("enchantment attribute amount refused: {error}");
                        0.0
                    });
                out.push((
                    a["attribute"].as_str().unwrap_or("").to_owned(),
                    a["id"].as_str().unwrap_or("").to_owned(),
                    f64::from(amount),
                    a["operation"].as_str().unwrap_or("add_value").to_owned(),
                ));
            }
        }
        out
    }
    /// `EnchantmentHelper.forEachModifier` as an item's tooltip lists them, one row per slot group.
    pub fn modifier_rows(&self, stack: &ItemStack) -> Vec<crate::item_data::ModifierRow> {
        let sources = self.generation_sources(None);
        let mut rows = Vec::new();
        for (id, level) in stack.all_enchantments().iter() {
            let Some(e) = self.get(id) else { continue };
            for a in e.effects["minecraft:attributes"]
                .as_array()
                .into_iter()
                .flatten()
            {
                let amount = enchant_values::eval_json_level_value(&a["amount"], *level, &sources)
                    .unwrap_or_else(|error| {
                        log::warn!("enchantment modifier amount refused: {error}");
                        0.0
                    });
                for slot in &e.slots {
                    rows.push(crate::item_data::ModifierRow::new(
                        a["attribute"].as_str().unwrap_or(""),
                        a["id"].as_str().unwrap_or(""),
                        f64::from(amount),
                        a["operation"].as_str().unwrap_or("add_value"),
                        slot,
                    ));
                }
            }
        }
        rows
    }
    /// Sum of `add_value` amounts of one attribute from enchantments on `stack`.
    pub fn attribute_add(&self, stack: Option<&ItemStack>, attribute: &str) -> f64 {
        stack.map_or(0.0, |s| {
            self.attributes(s)
                .iter()
                .filter(|a| a.0 == attribute && a.3 == "add_value")
                .map(|a| a.2)
                .sum()
        })
    }
    /// A resolved entity-type tag from the same pack stack as these enchantments.
    pub fn entity_in_tag(&self, entity: &str, tag: &str) -> bool {
        self.entity_tags
            .get(tag)
            .is_some_and(|set| set.contains(entity))
    }

    /// `EnchantmentHelper.runIterationOnEquipment`, restricted to enchantments
    /// that can answer `isImmuneToDamage`.
    pub fn damage_immunities<'a>(
        &'a self,
        equipment: impl IntoIterator<Item = (&'a [(Arc<str>, u32)], &'a str)> + 'a,
    ) -> impl Iterator<Item = (&'a Arc<str>, u32)> + 'a {
        equipment.into_iter().flat_map(move |(levels, slot)| {
            levels.iter().filter_map(move |(id, level)| {
                let enchantment = self.get(id)?;
                (enchantment.matches_slot(slot)
                    && enchantment
                        .effects
                        .get("minecraft:damage_immunity")
                        .is_some())
                .then_some((id, *level))
            })
        })
    }

    /// `Enchantment.isImmuneToDamage`: an active enchantment must match the current damage source.
    pub fn is_damage_immune<'a>(
        &self,
        active: impl IntoIterator<Item = (&'a Arc<str>, u32)>,
        context: &EffectContext<'_>,
        random: &mut impl RandomSource,
    ) -> bool {
        active.into_iter().any(|(id, level)| {
            self.get(id).is_some_and(|enchantment| {
                enchantment.effects["minecraft:damage_immunity"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .any(|entry| {
                        entry.get("requirements").is_none_or(|requirement| {
                            self.requirement_holds(requirement, level, context, random)
                        })
                    })
            })
        })
    }

    /// Evaluates an enchantment requirement predicate through the canonical K-P1 loot condition engine.
    pub fn condition(
        &self,
        c: &Value,
        level: u32,
        ctx: &EffectContext<'_>,
        random: &mut impl RandomSource,
    ) -> Result<bool, EnchantValueError> {
        let registries = EnchantRegistries::new(self, ctx);
        let bound = match ctx.items {
            Some(items) => {
                BoundJsonCondition::try_bind_in(items.loot_generation(), c, &registries)?
            }
            None => BoundJsonCondition::try_bind_with(c, &registries)?,
        };
        let items = EnchantItems(&registries);
        let this_reads = EnchantEntityReads { riding: ctx.riding };
        let this_facts = ctx
            .this
            .and_then(|id| registries.entity_row(id))
            .map(|row| LootEntityFacts {
                row,
                uuid: [0, 0, 0, 0],
                pos: Vec3::ZERO,
                flags: EntityFlagFacts::default(),
                lazy: &this_reads,
            });
        let attacker_facts = ctx
            .attacker
            .and_then(|id| registries.entity_row(id))
            .map(|row| LootEntityFacts {
                row,
                uuid: [1, 0, 0, 0],
                pos: Vec3::ZERO,
                flags: EntityFlagFacts::default(),
                lazy: &PLAIN_ENTITY_READS,
            });
        let direct_uuid = if ctx.is_direct {
            [1, 0, 0, 0]
        } else {
            [2, 0, 0, 0]
        };
        let direct_facts = ctx
            .direct_attacker
            .and_then(|id| registries.entity_row(id))
            .map(|row| LootEntityFacts {
                row,
                uuid: direct_uuid,
                pos: Vec3::ZERO,
                flags: EntityFlagFacts::default(),
                lazy: &PLAIN_ENTITY_READS,
            });
        let damage = registries.damage_id.as_ref().map(|_| DamageFacts {
            row: DamageTypeRow(0),
            direct: direct_facts,
            causing: attacker_facts,
            source_pos: Some(Vec3::ZERO),
        });
        let tool = ctx.tool.map(ToolId);
        let reads = EnchantReads::new(ctx, &registries);
        let block = reads.block_facts();
        let mut set = ParamSet::default().with(LootParam::Origin);
        if this_facts.is_some() {
            set = set.with(LootParam::ThisEntity);
        }
        if attacker_facts.is_some() {
            set = set.with(LootParam::AttackingEntity);
        }
        if direct_facts.is_some() {
            set = set.with(LootParam::DirectAttackingEntity);
        }
        if damage.is_some() {
            set = set.with(LootParam::DamageSource);
        }
        if tool.is_some() {
            set = set.with(LootParam::Tool);
        }
        if block.is_some() {
            set = set.with(LootParam::BlockState);
        }
        set = set.with(LootParam::EnchantmentLevel);
        if ctx.enchantment_active.is_some() {
            set = set.with(LootParam::EnchantmentActive);
        }
        let facts = LootFacts {
            set,
            origin: Some(Vec3::ZERO),
            this: this_facts,
            interacting: None,
            target: None,
            attacker: attacker_facts,
            direct_attacker: direct_facts,
            last_damage_player: None,
            damage,
            tool: tool.as_ref().map(|tool| tool as &dyn LootToolAccess),
            tool_extra: None,
            explosion_radius: None,
            block,
            enchantment_level: Some(i32::try_from(level).unwrap_or(i32::MAX)),
            enchantment_active: ctx.enchantment_active,
            container: None,
            luck: 0.0,
        };
        let mut effects = NoLootEffects;
        let mut cx = LootCx {
            ops: LootOps {
                facts: &facts,
                reads: &reads,
                items: &items,
                dynamic: None,
                effects: &mut effects,
            },
            stream: random,
        };
        let extra = EnchantExtra(ctx);
        Ok(bound.try_test_with_extra(&mut cx, &extra, &registries)?)
    }
}

/// `GenerationSources` view over a loaded `Enchantments` table and optional `Items` catalog.
pub struct EnchantmentSources<'a> {
    enchantments: &'a Enchantments,
    items: Option<&'a Items>,
}

impl RegistryRows for EnchantmentSources<'_> {
    fn row(&self, _registry: RowRegistry, _id: &Identifier) -> Option<u32> {
        None
    }

    fn has_tag(&self, _registry: RowRegistry, _tag: &Identifier, _row: u32) -> bool {
        false
    }
}

impl GenerationSources for EnchantmentSources<'_> {
    fn rows(&self) -> &dyn RegistryRows {
        self
    }

    fn has_entry(&self, registry: RegistryKind, id: &Identifier) -> bool {
        match registry {
            RegistryKind::Enchantment => self.enchantments.get(id.as_str()).is_some(),
            RegistryKind::WorldClock => default_clocks().layout_has(id.as_str()),
            RegistryKind::EnvironmentAttribute => {
                sunrise_world::environment_attributes::attribute(id.as_str()).is_some()
            }
            _ => false,
        }
    }

    fn has_tag(&self, registry: RegistryKind, tag: &Identifier) -> bool {
        matches!(registry, RegistryKind::Enchantment)
            && self.enchantments.tags.contains_key(tag.as_str())
    }

    fn has_row_tag(&self, registry: RowRegistry, tag: &Identifier) -> bool {
        match registry {
            RowRegistry::BLOCK => self
                .items
                .is_some_and(|items| items.block_tags.contains_key(tag.as_str())),
            RowRegistry::ITEM => self
                .items
                .is_some_and(|items| items.item_tags.contains_key(tag.as_str())),
            RowRegistry::ENTITY_TYPE => self.enchantments.entity_tags.contains_key(tag.as_str()),
            RowRegistry::DAMAGE_TYPE => self.enchantments.damage_tags.contains_key(tag.as_str()),
            _ => false,
        }
    }

    fn has_param_set(&self, _id: &Identifier) -> bool {
        false
    }

    fn registered(&self) -> Option<&dyn LootRegistry> {
        None
    }
}

struct EnchantmentLoadSources<'a> {
    has_admitted: &'a dyn Fn(&str) -> bool,
    has_tag: &'a dyn Fn(&str) -> bool,
    has_damage_tag: &'a dyn Fn(&str) -> bool,
}

impl RegistryRows for EnchantmentLoadSources<'_> {
    fn row(&self, _registry: RowRegistry, _id: &Identifier) -> Option<u32> {
        None
    }

    fn has_tag(&self, _registry: RowRegistry, _tag: &Identifier, _row: u32) -> bool {
        false
    }
}

impl GenerationSources for EnchantmentLoadSources<'_> {
    fn rows(&self) -> &dyn RegistryRows {
        self
    }

    fn has_entry(&self, registry: RegistryKind, id: &Identifier) -> bool {
        match registry {
            RegistryKind::Enchantment => (self.has_admitted)(id.as_str()),
            RegistryKind::WorldClock => default_clocks().layout_has(id.as_str()),
            RegistryKind::EnvironmentAttribute => {
                sunrise_world::environment_attributes::attribute(id.as_str()).is_some()
            }
            _ => false,
        }
    }

    fn has_tag(&self, registry: RegistryKind, tag: &Identifier) -> bool {
        matches!(registry, RegistryKind::Enchantment) && (self.has_tag)(tag.as_str())
    }

    fn has_row_tag(&self, registry: RowRegistry, tag: &Identifier) -> bool {
        registry == RowRegistry::DAMAGE_TYPE && (self.has_damage_tag)(tag.as_str())
    }

    fn has_param_set(&self, _id: &Identifier) -> bool {
        false
    }

    fn registered(&self) -> Option<&dyn LootRegistry> {
        None
    }
}

struct CachedClocks {
    layout: Arc<ClockLayout>,
    values: ClockValues,
}

impl CachedClocks {
    fn layout_has(&self, name: &str) -> bool {
        self.layout.resolve(name).is_some()
    }
}

fn default_clocks() -> &'static CachedClocks {
    static CLOCKS: std::sync::OnceLock<CachedClocks> = std::sync::OnceLock::new();
    CLOCKS.get_or_init(|| {
        let layout = ClockLayout::builtin();
        let totals: Arc<[i64]> = layout.ids().map(|_| 0).collect();
        let values = ClockValues::new(Arc::clone(&layout), totals).expect("builtin clock layout");
        CachedClocks { layout, values }
    })
}

fn overworld_id() -> &'static Identifier {
    static ID: std::sync::OnceLock<Identifier> = std::sync::OnceLock::new();
    ID.get_or_init(|| Identifier::parse("minecraft:overworld").expect("valid overworld id"))
}

fn fallback_block_id() -> &'static Identifier {
    static ID: std::sync::OnceLock<Identifier> = std::sync::OnceLock::new();
    ID.get_or_init(|| Identifier::parse("minecraft:air").expect("valid air id"))
}

/// What enchantment requirement predicates can see.
#[derive(Clone, Copy, Default)]
pub struct EffectContext<'a> {
    pub items: Option<&'a Items>,
    /// The tool for `match_tool` (the enchanted item, or the ammo for ammo_use).
    pub tool: Option<&'a str>,
    /// Damage type id (e.g. `minecraft:fall`).
    pub damage_type: Option<&'a str>,
    pub is_direct: bool,
    /// Entity type ids: the victim/user ("this"), attacker and direct attacker.
    pub this: Option<&'a str>,
    pub attacker: Option<&'a str>,
    pub direct_attacker: Option<&'a str>,
    /// The roles' fall distance and flying state, where the game knows them.
    pub this_motion: Option<(f64, bool)>,
    pub attacker_motion: Option<(f64, bool)>,
    pub direct_motion: Option<(f64, bool)>,
    /// Weather and sky at the context's origin, where available.
    pub weather: Option<(bool, bool)>,
    pub sees_sky: Option<bool>,
    pub hit_block: Option<&'a str>,
    pub hit_state: Option<&'a sunrise_world::chunk::BlockState>,
    pub movement_block: Option<&'a str>,
    pub grounded: Option<bool>,
    pub horizontal_speed: Option<f64>,
    pub tick: Option<u32>,
    /// Whether `this` is currently riding a vehicle (`minecraft:vehicle`).
    pub riding: bool,
    /// Whether the location-based enchantment is currently active (`enchantment_active_check`).
    pub enchantment_active: Option<bool>,
    /// The executing level's world-clock totals (`time_check`); `None` reads zero totals.
    pub clocks: Option<&'a ClockValues>,
}

struct EnchantRegistries<'a> {
    enchantments: &'a Enchantments,
    items: Option<&'a Items>,
    entity_ids: Vec<Identifier>,
    damage_id: Option<Identifier>,
    tool_id: Option<Identifier>,
    block_ids: Vec<Identifier>,
    clocks: Option<&'a ClockValues>,
}

impl<'a> EnchantRegistries<'a> {
    fn new(enchantments: &'a Enchantments, ctx: &EffectContext<'a>) -> Self {
        let mut entity_ids = Vec::with_capacity(3);
        for name in [ctx.this, ctx.attacker, ctx.direct_attacker]
            .into_iter()
            .flatten()
        {
            if let Ok(id) = Identifier::parse(name)
                && !entity_ids.contains(&id)
            {
                entity_ids.push(id);
            }
        }
        let damage_id = ctx.damage_type.and_then(|id| Identifier::parse(id).ok());
        let tool_id = ctx.tool.and_then(|id| Identifier::parse(id).ok());
        let mut block_ids = Vec::with_capacity(2);
        let hit_name = ctx
            .hit_state
            .map(|state| state.name.as_str())
            .or(ctx.hit_block);
        for name in [hit_name, ctx.movement_block].into_iter().flatten() {
            if let Ok(id) = Identifier::parse(name)
                && !block_ids.contains(&id)
            {
                block_ids.push(id);
            }
        }
        Self {
            enchantments,
            items: ctx.items,
            entity_ids,
            damage_id,
            tool_id,
            block_ids,
            clocks: ctx.clocks,
        }
    }

    fn entity_row(&self, name: &str) -> Option<EntityTypeRow> {
        let id = Identifier::parse(name).ok()?;
        self.entity_ids
            .iter()
            .position(|known| known == &id)
            .map(|index| EntityTypeRow(index as u32))
    }

    fn block_row(&self, name: &str) -> Option<BlockRow> {
        let id = Identifier::parse(name).ok()?;
        self.block_ids
            .iter()
            .position(|known| known == &id)
            .map(|index| BlockRow(index as u32))
    }
}

impl RegistryRows for EnchantRegistries<'_> {
    fn row(&self, registry: RowRegistry, id: &Identifier) -> Option<u32> {
        match registry {
            RowRegistry::ENTITY_TYPE => self
                .entity_ids
                .iter()
                .position(|known| known == id)
                .map(|index| index as u32),
            RowRegistry::DAMAGE_TYPE => (self.damage_id.as_ref() == Some(id)).then_some(0),
            RowRegistry::ITEM => (self.tool_id.as_ref() == Some(id)).then_some(0),
            RowRegistry::BLOCK => self
                .block_ids
                .iter()
                .position(|known| known == id)
                .map(|index| index as u32)
                .or(Some(u32::MAX)),
            _ => None,
        }
    }

    fn has_tag(&self, registry: RowRegistry, tag: &Identifier, row: u32) -> bool {
        match registry {
            RowRegistry::ENTITY_TYPE => self
                .entity_ids
                .get(row as usize)
                .is_some_and(|id| self.enchantments.entity_in_tag(id.as_str(), tag.as_str())),
            RowRegistry::DAMAGE_TYPE => {
                row == 0
                    && self.damage_id.as_ref().is_some_and(|id| {
                        self.enchantments
                            .damage_tags
                            .get(tag.as_str())
                            .is_some_and(|members| members.contains(id.as_str()))
                    })
            }
            RowRegistry::ITEM => {
                row == 0
                    && self.tool_id.as_ref().is_some_and(|id| {
                        self.items
                            .is_some_and(|items| items.item_in_tag(tag.as_str(), id.as_str()))
                    })
            }
            RowRegistry::BLOCK => self.block_ids.get(row as usize).is_some_and(|id| {
                self.items
                    .is_some_and(|items| items.block_in_tag(tag.as_str(), id.as_str()))
            }),
            _ => false,
        }
    }
}

impl LootRegistries for EnchantRegistries<'_> {
    fn item_id(&self, row: ItemRow) -> Option<&Identifier> {
        (row.0 == 0).then_some(self.tool_id.as_ref()).flatten()
    }

    fn id_of(&self, registry: RowRegistry, row: u32) -> Option<&Identifier> {
        match registry {
            RowRegistry::ENTITY_TYPE => self.entity_ids.get(row as usize),
            RowRegistry::DAMAGE_TYPE => (row == 0).then_some(self.damage_id.as_ref()).flatten(),
            RowRegistry::ITEM => (row == 0).then_some(self.tool_id.as_ref()).flatten(),
            RowRegistry::BLOCK => self.block_ids.get(row as usize),
            _ => None,
        }
    }
}

impl GenerationSources for EnchantRegistries<'_> {
    fn rows(&self) -> &dyn RegistryRows {
        self
    }

    fn has_entry(&self, registry: RegistryKind, id: &Identifier) -> bool {
        match registry {
            RegistryKind::Enchantment => self.enchantments.get(id.as_str()).is_some(),
            RegistryKind::WorldClock => self
                .clocks
                .unwrap_or(&default_clocks().values)
                .total_by_name(id.as_str())
                .is_some(),
            RegistryKind::EnvironmentAttribute => {
                sunrise_world::environment_attributes::attribute(id.as_str()).is_some()
            }
            _ => false,
        }
    }

    fn has_tag(&self, registry: RegistryKind, tag: &Identifier) -> bool {
        matches!(registry, RegistryKind::Enchantment)
            && self.enchantments.tags.contains_key(tag.as_str())
    }

    fn has_row_tag(&self, registry: RowRegistry, tag: &Identifier) -> bool {
        match registry {
            RowRegistry::BLOCK => self
                .items
                .is_some_and(|items| items.block_tags.contains_key(tag.as_str())),
            RowRegistry::ITEM => self
                .items
                .is_some_and(|items| items.item_tags.contains_key(tag.as_str())),
            RowRegistry::ENTITY_TYPE => self.enchantments.entity_tags.contains_key(tag.as_str()),
            RowRegistry::DAMAGE_TYPE => self.enchantments.damage_tags.contains_key(tag.as_str()),
            _ => false,
        }
    }

    fn has_param_set(&self, _id: &Identifier) -> bool {
        false
    }

    fn registered(&self) -> Option<&dyn LootRegistry> {
        None
    }
}

enum NoCandidate {}

struct EnchantItems<'a>(&'a EnchantRegistries<'a>);

impl LootItems for EnchantItems<'_> {
    type Stack = NoCandidate;
    type Candidate = NoCandidate;

    fn registries(&self) -> &dyn LootRegistries {
        self.0
    }

    fn candidate(&self, _item: ItemRow, _count: i32) -> NoCandidate {
        unreachable!("enchantment conditions roll no items")
    }

    fn from_stack(&self, stack: NoCandidate) -> NoCandidate {
        stack
    }

    fn edit<'c>(&self, c: &'c mut NoCandidate) -> &'c mut dyn LootStackEditAccess {
        match *c {}
    }

    fn max_stack(&self, c: &NoCandidate) -> i32 {
        match *c {}
    }

    fn split(&self, c: NoCandidate, _at: i32) -> (NoCandidate, NoCandidate) {
        match c {}
    }

    fn into_stack(&self, c: NoCandidate) -> NoCandidate {
        c
    }

    fn root_modifiers(&self) -> &[Arc<dyn LootRootModifier<Self>>] {
        &[]
    }

    fn in_tag(&self, registry: &str, tag: &str, id: &str) -> Option<bool> {
        match registry.strip_prefix("minecraft:").unwrap_or(registry) {
            "enchantment" => Some(self.0.enchantments.in_tag(tag, id)),
            _ => None,
        }
    }

    fn stack_components(&self, s: &dyn LootStackAccess) -> Result<Compound, LootError> {
        let prototype = self.item_prototype(s.item_id());
        Ok(sunrise_world::loot::copy::stack_components(
            prototype,
            s.components(),
        ))
    }

    fn item_prototype(&self, item: &str) -> Option<&Compound> {
        self.0.items?.component_defaults.get(item)
    }

    fn tool_components(
        &self,
        _tool: &dyn LootToolAccess,
        _extra: Option<&dyn LootAbilityTool>,
    ) -> Result<Compound, LootError> {
        Ok(Compound::new())
    }
}

struct ToolId<'a>(&'a str);

impl LootToolAccess for ToolId<'_> {
    fn item_id(&self) -> &str {
        self.0
    }

    fn enchantment_at(&self, _index: usize) -> Option<(&str, i32)> {
        None
    }
}

struct NoEffectsRead;

impl LootEffectsRead for NoEffectsRead {
    fn effect(&self, _id: &Identifier) -> Option<EffectFacts> {
        None
    }
}

struct NoSlotSource;

impl LootSlotSource for NoSlotSource {
    fn stack(&self, _slot: i32) -> Option<&dyn LootStackAccess> {
        None
    }
}

struct EnchantEntityReads {
    riding: bool,
}

static NO_EFFECTS_READ: NoEffectsRead = NoEffectsRead;
static NO_SLOT_SOURCE: NoSlotSource = NoSlotSource;
static PLAIN_ENTITY_READS: EnchantEntityReads = EnchantEntityReads { riding: false };

impl LootEntityReads for EnchantEntityReads {
    fn kind_facts(&self) -> EntityKindFacts<'_> {
        EntityKindFacts::default()
    }

    fn equipment(&self, _slot: EquipmentSlot) -> Option<&dyn LootStackAccess> {
        None
    }

    fn effects(&self) -> &dyn LootEffectsRead {
        &NO_EFFECTS_READ
    }

    fn vehicle(&self) -> Option<LootEntityFacts<'_>> {
        self.riding.then_some(LootEntityFacts {
            row: EntityTypeRow(u32::MAX),
            uuid: [3, 0, 0, 0],
            pos: Vec3::ZERO,
            flags: EntityFlagFacts::default(),
            lazy: &PLAIN_ENTITY_READS,
        })
    }

    fn passenger(&self) -> Option<LootEntityFacts<'_>> {
        None
    }

    fn targeted(&self) -> Option<LootEntityFacts<'_>> {
        None
    }

    fn nbt(&self) -> Option<&dyn LootNbtRead> {
        None
    }

    fn slots(&self, _range: SlotRange) -> &dyn LootSlotSource {
        &NO_SLOT_SOURCE
    }

    fn team(&self) -> Option<&str> {
        None
    }

    fn score(&self, _objective: &str) -> Option<i32> {
        None
    }
}

struct HitBlockDef<'a> {
    id: Identifier,
    props: Vec<(&'a str, [&'a str; 1])>,
}

impl LootBlockDefinition for HitBlockDef<'_> {
    fn id(&self) -> &Identifier {
        &self.id
    }

    fn property(&self, name: &str) -> Option<BlockPropertyKind<'_>> {
        let (_, val) = self.props.iter().find(|(key, _)| *key == name)?;
        Some(match val[0] {
            "true" | "false" => BlockPropertyKind::Boolean,
            text if text.parse::<i32>().is_ok() => BlockPropertyKind::Integer {
                min: i32::MIN,
                max: i32::MAX,
            },
            _ => BlockPropertyKind::Enum {
                values: val.as_slice(),
            },
        })
    }
}

struct EnchantReads<'a> {
    ctx: &'a EffectContext<'a>,
    block_def: HitBlockDef<'a>,
    block_props: Vec<(&'a str, &'a str)>,
    block_row: Option<BlockRow>,
}

impl<'a> EnchantReads<'a> {
    fn new(ctx: &'a EffectContext<'a>, registries: &EnchantRegistries<'a>) -> Self {
        let hit_name = ctx
            .hit_state
            .map(|state| state.name.as_str())
            .or(ctx.hit_block);
        let id = hit_name
            .and_then(|name| Identifier::parse(name).ok())
            .unwrap_or_else(|| fallback_block_id().clone());
        let block_row = hit_name.and_then(|name| registries.block_row(name));
        let (props, block_props) = match ctx.hit_state {
            Some(state) => (
                state
                    .properties
                    .iter()
                    .map(|(k, v)| (k.as_str(), [v.as_str()]))
                    .collect(),
                state
                    .properties
                    .iter()
                    .map(|(k, v)| (k.as_str(), v.as_str()))
                    .collect(),
            ),
            None => (Vec::new(), Vec::new()),
        };
        Self {
            ctx,
            block_def: HitBlockDef { id, props },
            block_props,
            block_row,
        }
    }

    fn block_facts(&self) -> Option<BlockFacts<'_>> {
        self.block_row.map(|block| BlockFacts {
            block,
            properties: &self.block_props,
            definition: &self.block_def,
            entity: None,
        })
    }
}

impl LootLevelReads for EnchantReads<'_> {
    fn level(&self) -> LevelFacts<'_> {
        LevelFacts {
            id: overworld_id(),
            game_time: 0,
            day_time: 0,
        }
    }

    fn clocks(&self) -> &ClockValues {
        self.ctx.clocks.unwrap_or(&default_clocks().values)
    }

    fn weather(&self) -> WeatherFacts {
        self.ctx
            .weather
            .map_or_else(WeatherFacts::default, |(raining, thundering)| {
                WeatherFacts {
                    raining,
                    thundering,
                }
            })
    }

    fn block(&self, _at: BlockPos) -> BlockFacts<'_> {
        BlockFacts {
            block: self.block_row.unwrap_or(BlockRow(u32::MAX)),
            properties: &self.block_props,
            definition: &self.block_def,
            entity: None,
        }
    }

    fn biome_in(&self, _at: BlockPos, _set: HolderSetRef) -> bool {
        false
    }

    fn env(&self, _attr: EnvAttr, _at: Vec3) -> EnvValue {
        EnvValue::Bool(false)
    }

    fn storage(&self, _id: &Identifier) -> Option<&dyn LootNbtRead> {
        None
    }

    fn score(&self, _holder: &str, _objective: &str) -> Option<i32> {
        None
    }

    fn location_matches(&self, predicate: &Value, _at: Vec3) -> Result<bool, LootError> {
        let obj = predicate.as_object().ok_or_else(|| {
            LootError::Effect(format!("malformed location predicate: {predicate}"))
        })?;
        for (key, value) in obj {
            match key.as_str() {
                "can_see_sky" => {
                    let want = value.as_bool().ok_or_else(|| {
                        LootError::Effect(format!("malformed can_see_sky: {value}"))
                    })?;
                    if self.ctx.sees_sky != Some(want) {
                        return Ok(false);
                    }
                }
                "block" => {
                    let Some(block) = self
                        .ctx
                        .hit_state
                        .map(|state| state.name.as_str())
                        .or(self.ctx.hit_block)
                    else {
                        let _ = value.as_object().ok_or_else(|| {
                            LootError::Effect(format!("malformed block predicate: {value}"))
                        })?;
                        return Ok(false);
                    };
                    if !effect_block_matches(value, block, self.ctx.items)? {
                        return Ok(false);
                    }
                }
                other => {
                    return Err(LootError::Effect(format!(
                        "enchantment location predicate reads unsupported field {other}"
                    )));
                }
            }
        }
        Ok(true)
    }
}

struct NoLootEffects;

impl LootEffects for NoLootEffects {
    fn nearest_structure(
        &mut self,
        _tag: HolderSetRef,
        _from: BlockPos,
        _radius: i32,
        _skip_known: bool,
    ) -> Option<BlockPos> {
        None
    }

    fn create_map(&mut self, _spec: MapSpec) -> Result<MapId, LootError> {
        Err(LootError::Effect(
            "enchantment conditions cannot create maps".into(),
        ))
    }
}

struct EnchantExtra<'a>(&'a EffectContext<'a>);

impl EnchantmentConditionExtra for EnchantExtra<'_> {
    fn entity_extra(&self, target: EntityTarget) -> EnchantmentEntityExtra<'_> {
        match target {
            EntityTarget::This => EnchantmentEntityExtra {
                on_ground: self.0.grounded,
                flying: self.0.this_motion.map(|(_, flying)| flying),
                fall_distance: self.0.this_motion.map(|(fall, _)| fall),
                horizontal_speed: self.0.horizontal_speed,
                movement_affected_by: self.0.movement_block,
                periodic_tick: self.0.tick,
            },
            EntityTarget::Attacker => EnchantmentEntityExtra {
                flying: self.0.attacker_motion.map(|(_, flying)| flying),
                fall_distance: self.0.attacker_motion.map(|(fall, _)| fall),
                ..Default::default()
            },
            EntityTarget::DirectAttacker => EnchantmentEntityExtra {
                flying: self.0.direct_motion.map(|(_, flying)| flying),
                fall_distance: self.0.direct_motion.map(|(fall, _)| fall),
                ..Default::default()
            },
            EntityTarget::AttackingPlayer
            | EntityTarget::TargetEntity
            | EntityTarget::InteractingEntity => EnchantmentEntityExtra::default(),
        }
    }

    fn block_matches(&self, block_predicate: &Value, block: &str) -> Result<bool, LootError> {
        effect_block_matches(block_predicate, block, self.0.items)
    }

    fn damage_is_direct(&self) -> Option<bool> {
        Some(self.0.is_direct)
    }
}

fn effect_block_matches(
    predicate: &Value,
    block: &str,
    items: Option<&Items>,
) -> Result<bool, LootError> {
    let obj = predicate
        .as_object()
        .ok_or_else(|| LootError::Effect(format!("malformed block predicate: {predicate}")))?;
    let Some(blocks) = obj.get("blocks") else {
        return Ok(true);
    };
    let check = |spec: &str| match spec.strip_prefix('#') {
        Some(tag) => items.is_some_and(|items| items.block_in_tag(tag, block)),
        None => spec == block,
    };
    match blocks {
        Value::String(spec) => Ok(check(spec)),
        Value::Array(specs) => {
            for spec in specs {
                let spec = spec.as_str().ok_or_else(|| {
                    LootError::Effect(format!("malformed block holder set: {blocks}"))
                })?;
                if check(spec) {
                    return Ok(true);
                }
            }
            Ok(false)
        }
        _ => Err(LootError::Effect(format!(
            "malformed block holder set: {blocks}"
        ))),
    }
}
fn next_int<R: RandomSource>(random: &mut R, bound: i32) -> i32 {
    random.next_int_bound(bound.max(1)).unwrap_or(0)
}
#[cfg(any(test, feature = "test-support"))]
pub mod tests {
    use super::*;
    use serde_json::json;
    #[cfg(test)]
    use sunrise_core::random::LegacyRandom;

    #[test]
    fn synced_unknown_damage_retains_enchantment_definition() {
        let definition = json!({"description":"Remote", "effects":{"minecraft:damage":[
            {"effect":{"type":"remote:damage"}}
        ]}});
        let table = sample()
            .with_entries([("remote:enchantment", &definition)])
            .unwrap()
            .unwrap();
        assert!(table.get("remote:enchantment").is_some());
    }

    #[test]
    fn damage_requirements_and_value_effects_advance_different_owners() {
        let mut enchantments = sample();
        let index = enchantments.index["minecraft:sharpness"];
        enchantments.list[index].effects = json!({"minecraft:damage":[{
            "effect":{"type":"minecraft:remove_binomial", "chance":0.5},
            "requirements":{"type":"minecraft:random_chance", "chance":1.0}
        }]});
        let mut level = LegacyRandom::new(42);
        let mut victim = LegacyRandom::new(0);
        let value = enchantments.modify_entity_value(
            &[("minecraft:sharpness".into(), 1)],
            "minecraft:damage",
            &EffectContext::default(),
            &mut level,
            &mut victim,
            2.0,
        );
        // Java Random(0) first two floats are greater than 0.5.
        assert_eq!(value, 2.0);
        assert_eq!(level.next_int(), 234_785_527);
        assert_eq!(victim.next_int(), 1_033_096_058);
    }

    #[test]
    fn unknown_nested_effect_identifies_its_component_and_kind() {
        let ench = Enchantments::default();
        let sources = ench.generation_sources(None);
        for component in ["minecraft:damage", "minecraft:post_attack"] {
            let effects = json!({(component): [{"effect":{"type":"all_of", "effects":[{"type":"missing:effect"}]}}]});
            let error =
                BoundEffects::decode(&effects, &EnchantmentEffectRegistry::default(), &sources)
                    .err()
                    .unwrap();
            assert!(error.starts_with(component));
            assert!(error.ends_with("missing:effect"));
        }
    }

    #[test]
    fn binomial_draws_for_fractional_and_unordered_inputs() {
        let ench = Enchantments::default();
        let sources = ench.generation_sources(None);
        let effect = json!({"type":"remove_binomial", "chance":0.0});
        let mut random = LegacyRandom::new(42);
        assert_eq!(
            enchant_values::eval_json_value_effect(&effect, 1, &mut random, 0.5, &sources).unwrap(),
            0.5
        );
        assert_eq!(random.next_int(), 234_785_527);
        let mut random = LegacyRandom::new(42);
        let mut gaussian = random.clone();
        gaussian.next_gaussian();
        assert!(
            enchant_values::eval_json_value_effect(&effect, 1, &mut random, f32::NAN, &sources)
                .unwrap()
                .is_nan()
        );
        assert_eq!(random.next_int(), gaussian.next_int());
        let effect = json!({"type":"exponential", "base":4, "exponent":0.5});
        assert_eq!(
            enchant_values::eval_json_value_effect(&effect, 1, &mut random, 2_000.0, &sources)
                .unwrap(),
            4_000.0
        );
    }

    #[test]
    fn damage_without_custom_nodes_preserves_vanilla_values_and_random() {
        let enchantments = sample();
        let mut stack = ItemStack::new("minecraft:diamond_sword", 1);
        for (levels, expected) in [
            (vec![], 7.0),
            (vec![("minecraft:sharpness".into(), 3)], 9.0),
            (vec![("minecraft:smite".into(), 2)], 12.0),
        ] {
            stack.data_mut().enchantments = levels;
            let context = EffectContext {
                this: Some("minecraft:zombie"),
                ..Default::default()
            };
            let mut random = LegacyRandom::new(42);
            assert_eq!(
                enchantments.modify_entity_value(
                    &stack.all_enchantments(),
                    "minecraft:damage",
                    &context,
                    &mut random,
                    &mut LegacyRandom::new(0),
                    7.0,
                ),
                expected
            );
            assert_eq!(random.next_int(), -1_170_105_035);
        }
    }

    #[test]
    fn world_pack_definitions_join_catalog_in_overlay_priority() {
        let root = std::env::temp_dir().join(format!(
            "sunrise-enchantment-overlay-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let write = |path: &str, value: &Value| {
            let path = root.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, serde_json::to_vec(value).unwrap()).unwrap();
            std::fs::read(path).unwrap()
        };
        let definition = |description: &str, max_level| {
            json!({
                "description": description, "supported_items": "minecraft:diamond_sword",
                "weight": 1, "max_level": max_level,
                "min_cost": {"base": 1, "per_level_above_first": 0},
                "max_cost": {"base": 1, "per_level_above_first": 0},
                "anvil_cost": 1, "slots": ["mainhand"],
                "effects": {"minecraft:damage": [{"effect": {"type": "minecraft:add", "value": 2.0}}]}
            })
        };
        write(
            "data/minecraft/enchantment/mending.json",
            &definition("Vanilla retained", 1),
        );
        write(
            "data/minecraft/enchantment/sharpness.json",
            &definition("Vanilla base", 5),
        );
        write(
            "data/minecraft/tags/enchantment/fixture.json",
            &json!({"values": ["minecraft:mending"]}),
        );
        write(
            "data/minecraft/tags/damage_type/fixture.json",
            &json!({"values": ["minecraft:generic"]}),
        );
        write(
            "data/minecraft/tags/entity_type/fixture.json",
            &json!({"values": ["minecraft:pig"]}),
        );
        let custom = write(
            "packs/custom/data/wpenchant/enchantment/loaded.json",
            &definition("Custom loaded", 1),
        );
        let low = write(
            "packs/low/data/minecraft/enchantment/sharpness.json",
            &definition("Lower override", 2),
        );
        let high = write(
            "packs/high/data/minecraft/enchantment/sharpness.json",
            &definition("Higher override", 3),
        );
        let tag = write(
            "packs/custom/data/wpenchant/tags/enchantment/fixture.json",
            &json!({"values": ["wpenchant:loaded"]}),
        );
        let files = vec![
            ("enchantment/wpenchant:loaded".to_owned(), vec![custom]),
            (
                "enchantment/minecraft:sharpness".to_owned(),
                vec![low, high],
            ),
            ("tags/wpenchant:enchantment/fixture".to_owned(), vec![tag]),
        ];
        write("items.json", &json!({}));
        write("entity-types.json", &json!({"minecraft:pig": {}}));
        let defaults = sunrise_world::item_defaults::read(&root).unwrap();
        let base = Enchantments::load(&root, &defaults).unwrap();
        let loaded = Enchantments::load_with(
            &root,
            &sunrise_world::loot::PackOverlay {
                files: &files,
                ..sunrise_world::loot::PackOverlay::default()
            },
            &defaults,
        )
        .unwrap();
        assert_eq!(
            loaded.get("minecraft:mending").unwrap().description,
            "Vanilla retained"
        );
        assert_eq!(loaded.damage_tags, base.damage_tags);
        assert_eq!(loaded.entity_tags, base.entity_tags);
        assert_eq!(
            loaded.tag("minecraft:fixture"),
            base.tag("minecraft:fixture")
        );
        assert!(loaded.in_tag("wpenchant:fixture", "wpenchant:loaded"));
        assert!(loaded.get("wpenchant:missing").is_none());
        let custom = loaded
            .get("wpenchant:loaded")
            .expect("actual overlay definition must enter the catalog");
        assert_eq!(custom.description, "Custom loaded");
        assert_eq!(custom.max_level, 1);
        assert_eq!(
            loaded.get("minecraft:sharpness").unwrap().description,
            "Higher override"
        );
        assert_eq!(loaded.get("minecraft:sharpness").unwrap().max_level, 3);
        assert_eq!(
            loaded.modify_value_with(
                "wpenchant:loaded",
                1,
                "minecraft:damage",
                &EffectContext::default(),
                &mut LegacyRandom::new(0),
                1.0
            ),
            3.0
        );
        assert!(
            Enchantments::load(&root, &defaults)
                .unwrap()
                .get("wpenchant:loaded")
                .is_none()
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    /// A content mod's enchantments (`data/<ns>/enchantment/`, copied into the
    /// resource root beside vanilla's) join the catalog with their own tags and
    /// English names, nested files keep their path, and a world's pack still
    /// replaces one.
    #[test]
    fn mod_namespace_definitions_join_catalog() {
        let root = std::env::temp_dir().join(format!(
            "sunrise-enchantment-mods-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let write = |path: &str, value: &Value| {
            let path = root.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, serde_json::to_vec(value).unwrap()).unwrap();
            std::fs::read(path).unwrap()
        };
        std::fs::create_dir_all(root.join("data/harvestmod/enchantment/tools")).unwrap();
        std::fs::write(
            root.join("data/harvestmod/enchantment/tools/broken.json"),
            b"{",
        )
        .unwrap();
        let definition = |description: Value, max_level| {
            json!({
                "description": description, "supported_items": "minecraft:diamond_hoe",
                "weight": 1, "max_level": max_level,
                "min_cost": {"base": 1, "per_level_above_first": 0},
                "max_cost": {"base": 1, "per_level_above_first": 0},
                "anvil_cost": 1, "slots": ["mainhand"],
                "exclusive_set": "#harvestmod:exclusive/area"
            })
        };
        write(
            "data/minecraft/enchantment/mending.json",
            &json!({"description": "Mending", "supported_items": "minecraft:diamond_hoe",
                "max_level": 1, "weight": 2, "anvil_cost": 4, "slots": ["any"],
                "min_cost": {"base": 1, "per_level_above_first": 0},
                "max_cost": {"base": 1, "per_level_above_first": 0}}),
        );
        write(
            "data/harvestmod/enchantment/scythe.json",
            &definition(json!({"translate": "enchantment.harvestmod.scythe"}), 3),
        );
        write(
            "data/harvestmod/enchantment/tools/sweep.json",
            &definition(json!("Sweep"), 1),
        );
        write(
            "data/harvestmod/tags/enchantment/exclusive/area.json",
            &json!({"values": ["harvestmod:scythe", "harvestmod:tools/sweep"]}),
        );
        write(
            "data/minecraft/tags/enchantment/in_enchanting_table.json",
            &json!({"values": ["minecraft:mending", "harvestmod:scythe"]}),
        );
        write(
            "assets/harvestmod/lang/en_us.json",
            &json!({"enchantment.harvestmod.scythe": "Scythe", "item.harvestmod.x": "X"}),
        );
        write("items.json", &json!({}));
        let defaults = sunrise_world::item_defaults::read(&root).unwrap();
        let loaded = Enchantments::load(&root, &defaults).unwrap();
        let scythe = loaded
            .get("harvestmod:scythe")
            .expect("a mod's own enchantment must enter the catalog");
        assert_eq!(scythe.description, "Scythe");
        assert_eq!(scythe.max_level, 3);
        assert!(scythe.exclusive.contains("harvestmod:tools/sweep"));
        assert_eq!(
            loaded.get("harvestmod:tools/sweep").unwrap().description,
            "Sweep"
        );
        assert!(loaded.in_tag("harvestmod:exclusive/area", "harvestmod:scythe"));
        assert!(loaded.in_tag("minecraft:in_enchanting_table", "harvestmod:scythe"));
        assert!(loaded.get("minecraft:mending").is_some());
        assert!(loaded.get("minecraft:scythe").is_none());
        assert!(loaded.get("harvestmod:tools/broken").is_none());

        // A world's pack replaces the mod's definition for its id.
        let pack = write(
            "packs/p/data/harvestmod/enchantment/scythe.json",
            &definition(json!("Pack scythe"), 5),
        );
        let files = vec![("enchantment/harvestmod:scythe".to_owned(), vec![pack])];
        let packed = Enchantments::load_with(
            &root,
            &sunrise_world::loot::PackOverlay::new(&files),
            &defaults,
        )
        .unwrap();
        let scythe = packed.get("harvestmod:scythe").unwrap();
        assert_eq!(scythe.description, "Pack scythe");
        assert_eq!(scythe.max_level, 5);
        std::fs::remove_dir_all(root).unwrap();
    }

    /// A small registry built from literal JSON matching the vanilla files.
    pub fn sample() -> Enchantments {
        let defs = [
            (
                "minecraft:sharpness",
                json!({"anvil_cost":1,"description":{"translate":"enchantment.minecraft.sharpness"},"exclusive_set":"#minecraft:exclusive_set/damage","max_cost":{"base":21,"per_level_above_first":11},"max_level":5,"min_cost":{"base":1,"per_level_above_first":11},"primary_items":"#minecraft:enchantable/melee_weapon","supported_items":"#minecraft:enchantable/sharp_weapon","weight":10,"slots":["mainhand"],"effects":{"minecraft:damage":[{"effect":{"type":"minecraft:add","value":{"type":"minecraft:linear","base":1.0,"per_level_above_first":0.5}}}]}}),
            ),
            (
                "minecraft:smite",
                json!({"anvil_cost":2,"exclusive_set":"#minecraft:exclusive_set/damage","max_cost":{"base":25,"per_level_above_first":8},"max_level":5,"min_cost":{"base":5,"per_level_above_first":8},"primary_items":"#minecraft:enchantable/melee_weapon","supported_items":"#minecraft:enchantable/weapon","weight":5,"effects":{"minecraft:damage":[{"effect":{"type":"minecraft:add","value":{"type":"minecraft:linear","base":2.5,"per_level_above_first":2.5}},"requirements":{"type":"minecraft:entity_properties","entity":"this","predicate":{"minecraft:entity_type":"#minecraft:sensitive_to_smite"}}}]}}),
            ),
            (
                "minecraft:unbreaking",
                json!({"anvil_cost":2,"max_cost":{"base":55,"per_level_above_first":8},"max_level":3,"min_cost":{"base":5,"per_level_above_first":8},"supported_items":"#minecraft:enchantable/durability","weight":5,"effects":{"minecraft:item_damage":[{"effect":{"type":"minecraft:remove_binomial","chance":{"type":"minecraft:fraction","denominator":{"type":"minecraft:linear","base":2.0,"per_level_above_first":1.0},"numerator":{"type":"minecraft:linear","base":1.0,"per_level_above_first":1.0}}}}]}}),
            ),
            (
                "minecraft:mending",
                json!({"anvil_cost":4,"max_cost":{"base":75,"per_level_above_first":25},"max_level":1,"min_cost":{"base":25,"per_level_above_first":25},"supported_items":"#minecraft:enchantable/durability","weight":2}),
            ),
            (
                "minecraft:feather_falling",
                json!({"anvil_cost":2,"max_cost":{"base":11,"per_level_above_first":6},"max_level":4,"min_cost":{"base":5,"per_level_above_first":6},"supported_items":"#minecraft:enchantable/foot_armor","weight":5,"effects":{"minecraft:damage_protection":[{"effect":{"type":"minecraft:add","value":{"type":"minecraft:linear","base":3.0,"per_level_above_first":3.0}},"requirements":{"type":"minecraft:damage_source_properties","predicate":{"tags":[{"expected":true,"id":"#minecraft:is_fall"},{"expected":false,"id":"#minecraft:bypasses_invulnerability"}]}}}]}}),
            ),
            (
                "minecraft:binding_curse",
                json!({"anvil_cost":8,"description":{"translate":"enchantment.minecraft.binding_curse"},"effects":{"minecraft:prevent_armor_change":{}},"max_cost":{"base":50,"per_level_above_first":0},"max_level":1,"min_cost":{"base":25,"per_level_above_first":0},"slots":["armor"],"supported_items":"#minecraft:enchantable/equippable","weight":1}),
            ),
            // A data pack's own enchantment with Curse of Binding's effect under another id.
            (
                "test:clinging",
                json!({"anvil_cost":8,"description":"Clinging","effects":{"minecraft:prevent_armor_change":{}},"max_cost":{"base":50,"per_level_above_first":0},"max_level":1,"min_cost":{"base":25,"per_level_above_first":0},"slots":["armor"],"supported_items":"#minecraft:enchantable/equippable","weight":1}),
            ),
        ];
        let list: Vec<Enchantment> = defs
            .iter()
            .map(|(id, v)| Enchantment {
                id: Arc::from(*id),
                description: id.trim_start_matches("minecraft:").into(),
                description_key: v["description"]["translate"].as_str().unwrap_or("").into(),
                description_text: sunrise_game_data::scoreboard::comp_text(&v["description"]),
                max_level: v["max_level"].as_u64().unwrap() as u32,
                weight: v["weight"].as_u64().unwrap() as u32,
                anvil_cost: v["anvil_cost"].as_u64().unwrap() as u32,
                min_cost: Cost::parse(&v["min_cost"]),
                max_cost: Cost::parse(&v["max_cost"]),
                supported: string_list(&v["supported_items"]),
                primary: v.get("primary_items").map(string_list),
                exclusive: if v["exclusive_set"].is_null() {
                    FxHashSet::default()
                } else {
                    [
                        Arc::from("minecraft:sharpness"),
                        Arc::from("minecraft:smite"),
                    ]
                    .into_iter()
                    .collect()
                },
                slots: vec![],
                effects: v["effects"].clone(),
            })
            .collect();
        let index = list
            .iter()
            .enumerate()
            .map(|(i, e)| (e.id.clone(), i))
            .collect();
        let pool: Vec<Arc<str>> = [
            "minecraft:feather_falling",
            "minecraft:sharpness",
            "minecraft:smite",
            "minecraft:unbreaking",
            "minecraft:mending",
        ]
        .iter()
        .map(|s| Arc::from(*s))
        .collect();
        let mut tags = FxHashMap::default(); // LOOKUP
        tags.insert(
            "minecraft:in_enchanting_table".to_owned(),
            pool[..4].to_vec(),
        );
        tags.insert(
            "minecraft:tooltip_order".to_owned(),
            vec![
                Arc::from("minecraft:sharpness"),
                Arc::from("minecraft:unbreaking"),
            ],
        );
        let mut entity_tags = HashMap::new();
        entity_tags.insert(
            "minecraft:sensitive_to_smite".to_owned(),
            ["minecraft:zombie".to_owned()].into_iter().collect(),
        );
        let mut damage_tags = FxHashMap::default(); // LOOKUP
        damage_tags.insert(
            "minecraft:is_fall".to_owned(),
            ["minecraft:fall".to_owned()].into_iter().collect(),
        );
        let mut props = FxHashMap::default(); // LOOKUP
        for (item, value) in [
            ("minecraft:diamond_sword", 10),
            ("minecraft:iron_sword", 14),
            ("minecraft:book", 1),
            ("minecraft:iron_boots", 9),
        ] {
            props.insert(
                Arc::from(item),
                ItemProps {
                    enchantable: value,
                    ..Default::default()
                },
            );
        }
        Enchantments {
            list,
            index,
            bound_effects: Arc::default(),
            tags,
            entity_tags: Arc::new(entity_tags),
            damage_tags: Arc::new(damage_tags),
            props: Arc::new(props),
            lang: Arc::default(),
            primary_answers: Default::default(),
            support_answers: Default::default(),
            providers: Arc::default(),
        }
    }
    pub fn sample_items() -> Items {
        let mut item_tags: HashMap<String, HashSet<String>> = HashMap::new();
        let swords = ["minecraft:diamond_sword", "minecraft:iron_sword"];
        for tag in [
            "enchantable/melee_weapon",
            "enchantable/sharp_weapon",
            "enchantable/weapon",
            "enchantable/durability",
        ] {
            item_tags.insert(
                format!("minecraft:{tag}"),
                swords.iter().map(|s| (*s).to_owned()).collect(),
            );
        }
        item_tags
            .get_mut("minecraft:enchantable/durability")
            .unwrap()
            .insert("minecraft:iron_boots".into());
        item_tags.insert(
            "minecraft:enchantable/foot_armor".into(),
            ["minecraft:iron_boots".to_owned()].into_iter().collect(),
        );
        Items::for_tests(item_tags)
    }

    #[test]
    fn support_precedes_primary_tags_and_primary_answers_can_withhold_books() {
        let (mut e, items) = (sample(), sample_items());
        let sharp: Arc<str> = "minecraft:sharpness".into();
        let index = e.index[&sharp];
        e.list[index].primary = Some(vec![
            "minecraft:stick".into(),
            "minecraft:iron_sword".into(),
        ]);
        let at_30 =
            |item: &str| e.available_results(&items, 30, item, std::slice::from_ref(&sharp));
        assert!(at_30("minecraft:stick").is_empty());
        assert_eq!(at_30("minecraft:iron_sword"), [(sharp.clone(), 3)]);
        e.support_answers().install(HashMap::from([
            (
                "minecraft:stick".into(),
                HashMap::from([(sharp.clone(), true)]),
            ),
            (
                "minecraft:glass".into(),
                HashMap::from([(sharp.clone(), true)]),
            ),
            (
                "minecraft:iron_sword".into(),
                HashMap::from([(sharp.clone(), false)]),
            ),
        ]));
        assert_eq!(
            at_30("minecraft:stick"),
            [(sharp.clone(), 3)],
            "support can admit an item in primary_items but outside supported_items"
        );
        assert!(
            at_30("minecraft:glass").is_empty(),
            "support does not bypass primary_items"
        );
        assert!(
            at_30("minecraft:iron_sword").is_empty(),
            "primary_items does not bypass support"
        );
        assert_eq!(at_30("minecraft:book"), [(sharp.clone(), 3)]);
        e.primary_answers().install(HashMap::from([(
            "minecraft:book".into(),
            HashMap::from([(sharp.clone(), false)]),
        )]));
        assert!(
            at_30("minecraft:book").is_empty(),
            "a primary answer can withhold the plain book's default eligibility"
        );
    }

    #[test]
    fn items_random_enchantment_reads_support_without_filtering_unrestricted_rolls() {
        let mut items = sample_items();
        items.enchantments = sample().into();
        for (item, supported) in [
            ("minecraft:diamond_sword", true),
            ("minecraft:enchanted_book", false),
        ] {
            for compatible in [true, false] {
                let table = json!({"pools":[{"rolls":1,"entries":[{
                    "type":"minecraft:item", "name":item, "modifier":[{
                        "type":"minecraft:enchant_randomly", "options":"minecraft:mending", "only_compatible":compatible
                    }]
                }]}]});
                let roll = || {
                    let rows = crate::loot_predicate_tests::Rows::of([
                        "minecraft:diamond_sword",
                        "minecraft:enchanted_book",
                    ]);
                    crate::loot_predicate_tests::roll_inline(
                        &items,
                        &rows,
                        &crate::loot_predicate_tests::StubReads::new(),
                        &crate::loot_predicate_tests::blank_facts(),
                        &table,
                        &mut sunrise_core::random::LegacyRandom::new(1),
                    )
                    .expect("enchant_randomly rolls")[0]
                        .crafting_enchantments()
                        .to_vec()
                };
                let answers = items.enchantments.support_answers();
                for answer in [None, Some(false), Some(true), None] {
                    match answer {
                        Some(value) => answers.install(HashMap::from([(
                            item.into(),
                            HashMap::from([("minecraft:mending".into(), value)]),
                        )])),
                        None => answers.clear(),
                    }
                    if !compatible || answer.unwrap_or(supported) {
                        assert_eq!(roll(), [(Arc::from("minecraft:mending"), 1)]);
                    } else {
                        assert!(roll().is_empty(), "{item}, {answer:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn level_based_values() {
        let ench = Enchantments::default();
        let sources = ench.generation_sources(None);
        assert_eq!(
            enchant_values::eval_json_level_value(
                &json!({"type":"minecraft:linear","base":1.0,"per_level_above_first":0.5}),
                5,
                &sources
            )
            .unwrap(),
            3.0
        );
        assert_eq!(
            enchant_values::eval_json_level_value(
                &json!({"type":"minecraft:levels_squared","added":1.0}),
                3,
                &sources
            )
            .unwrap(),
            10.0
        );
        assert_eq!(
            enchant_values::eval_json_level_value(
                &json!({"type":"minecraft:fraction","numerator":{"type":"minecraft:linear","base":1.0,"per_level_above_first":1.0},"denominator":{"type":"minecraft:linear","base":2.0,"per_level_above_first":1.0}}),
                3,
                &sources
            )
            .unwrap(),
            0.75
        );
        assert_eq!(level_name(4), "IV");
        assert_eq!(
            Cost {
                base: 1,
                per_level: 11
            }
            .calculate(5),
            45
        );
    }

    #[test]
    fn enchantment_cost_wraps_like_java_int() {
        let cost = Cost {
            base: i32::MAX,
            per_level: 1,
        };
        assert_eq!(cost.calculate(2), i32::MIN);
    }

    #[test]
    fn enchanting_cost_matches_vanilla_formula() {
        let e = sample();
        // Replays EnchantmentHelper.getEnchantmentCost draws by hand.
        for seed in [0i64, 1, 42, -7, 123456] {
            for bookcases in [0, 5, 15, 20] {
                let mut a = LegacyRandom::new(seed);
                let mut b = LegacyRandom::new(seed);
                let costs: Vec<i32> = (0..3)
                    .map(|slot| {
                        e.enchantment_cost(&mut a, slot, bookcases, "minecraft:diamond_sword")
                    })
                    .collect();
                let bc = bookcases.min(15);
                let expect: Vec<i32> = (0..3)
                    .map(|slot| {
                        let s = b.next_int_bound(8).unwrap()
                            + 1
                            + (bc >> 1)
                            + b.next_int_bound(bc + 1).unwrap();
                        match slot {
                            0 => (s / 3).max(1),
                            1 => s * 2 / 3 + 1,
                            _ => s.max(bc * 2),
                        }
                    })
                    .collect();
                assert_eq!(costs, expect);
                assert!(costs[2] <= 30);
            }
        }
        assert_eq!(
            e.enchantment_cost(&mut LegacyRandom::new(0), 0, 15, "minecraft:stick"),
            0
        );
    }

    #[test]
    fn selection_respects_costs_and_exclusivity() {
        let e = sample();
        let items = sample_items();
        let pool = e.tag("minecraft:in_enchanting_table").to_vec();
        for seed in 0..200 {
            let mut r = LegacyRandom::new(seed);
            let picked = e.select(
                &items,
                &mut r,
                &ItemStack::new("minecraft:diamond_sword", 1),
                30,
                &pool,
            );
            assert!(!picked.is_empty());
            let has = |id: &str| picked.iter().any(|(p, _)| &**p == id);
            assert!(
                !(has("minecraft:sharpness") && has("minecraft:smite")),
                "{picked:?}"
            );
            assert!(!has("minecraft:feather_falling"));
            for (id, l) in &picked {
                assert!(*l >= 1 && *l <= e.get(id).unwrap().max_level);
            }
        }
        // Books accept every enchantment in the pool.
        let mut r = LegacyRandom::new(3);
        let available = e.available_results(&items, 20, "minecraft:book", &pool);
        assert!(
            available
                .iter()
                .any(|(id, _)| &**id == "minecraft:feather_falling")
        );
        assert!(
            e.select(
                &items,
                &mut r,
                &ItemStack::new("minecraft:stick", 1),
                30,
                &pool
            )
            .is_empty()
        );
    }

    #[test]
    fn damage_source_requirements_match_each_entity_role_and_refuse_absent_entities() {
        let mut enchantments = sample();
        let id: Arc<str> = "minecraft:sharpness".into();
        let requirements = json!({"type":"minecraft:damage_source_properties","predicate":{
            "source_entity":{"minecraft:entity_type":"minecraft:skeleton"},
            "direct_entity":{"minecraft:entity_type":"minecraft:arrow"},
            "is_direct":false
        }});
        let index = enchantments.index[id.as_ref()];
        enchantments.list[index].slots = vec!["hand".into()];
        enchantments.list[index].effects = json!({
            "minecraft:damage_immunity":[{"requirements":requirements}],
            "minecraft:damage":[{"requirements":requirements,"effect":{"type":"minecraft:add","value":3}}]
        });
        let levels = [(id, 1)];
        let arrow = EffectContext {
            damage_type: Some("minecraft:arrow"),
            attacker: Some("minecraft:skeleton"),
            direct_attacker: Some("minecraft:arrow"),
            ..Default::default()
        };
        for (ctx, matches) in [
            (arrow, true),
            (
                EffectContext {
                    attacker: None,
                    ..arrow
                },
                false,
            ),
            (
                EffectContext {
                    direct_attacker: None,
                    ..arrow
                },
                false,
            ),
            (
                EffectContext {
                    attacker: arrow.direct_attacker,
                    direct_attacker: arrow.attacker,
                    ..arrow
                },
                false,
            ),
            (
                EffectContext {
                    damage_type: Some("minecraft:cactus"),
                    is_direct: true,
                    ..Default::default()
                },
                false,
            ),
        ] {
            let mut random = LegacyRandom::new(0);
            assert_eq!(
                enchantments.is_damage_immune(
                    enchantments.damage_immunities([(&levels[..], "mainhand")]),
                    &ctx,
                    &mut random,
                ),
                matches
            );
            assert_eq!(
                enchantments.modify_entity_value(
                    &levels,
                    "minecraft:damage",
                    &ctx,
                    &mut random,
                    &mut LegacyRandom::new(0),
                    2.0,
                ),
                if matches { 5.0 } else { 2.0 }
            );
        }
    }

    #[test]
    fn value_effects_and_requirements() {
        let e = sample();
        let items = sample_items();
        let mut sword = ItemStack::new("minecraft:diamond_sword", 1);
        sword.enchant("minecraft:sharpness", 5);
        let mut r = LegacyRandom::new(1);
        let ctx = EffectContext {
            items: Some(&items),
            this: Some("minecraft:zombie"),
            ..Default::default()
        };
        assert_eq!(
            e.modify_value(Some(&sword), "minecraft:damage", &ctx, &mut r, 0.0),
            3.0
        );
        let mut smite = ItemStack::new("minecraft:diamond_sword", 1);
        smite.enchant("minecraft:smite", 2);
        assert_eq!(
            e.modify_value(Some(&smite), "minecraft:damage", &ctx, &mut r, 0.0),
            5.0
        );
        let pig = EffectContext {
            this: Some("minecraft:pig"),
            ..ctx
        };
        assert_eq!(
            e.modify_value(Some(&smite), "minecraft:damage", &pig, &mut r, 0.0),
            0.0
        );
        let mut boots = ItemStack::new("minecraft:iron_boots", 1);
        boots.enchant("minecraft:feather_falling", 4);
        let fall = EffectContext {
            damage_type: Some("minecraft:fall"),
            ..Default::default()
        };
        assert_eq!(
            e.modify_value(
                Some(&boots),
                "minecraft:damage_protection",
                &fall,
                &mut r,
                0.0
            ),
            12.0
        );
        let lava = EffectContext {
            damage_type: Some("minecraft:lava"),
            ..Default::default()
        };
        assert_eq!(
            e.modify_value(
                Some(&boots),
                "minecraft:damage_protection",
                &lava,
                &mut r,
                0.0
            ),
            0.0
        );
        // Unbreaking III keeps about 1/4 of durability hits.
        let mut tool = ItemStack::new("minecraft:diamond_sword", 1);
        tool.enchant("minecraft:unbreaking", 3);
        let kept: f32 = (0..4000)
            .map(|_| e.modify_value(Some(&tool), "minecraft:item_damage", &ctx, &mut r, 1.0))
            .sum();
        assert!((800.0..1200.0).contains(&kept), "{kept}");
    }

    #[test]
    fn names_and_tooltip_order() {
        let e = sample();
        assert_eq!(e.full_name("minecraft:mending", 1).0, "mending");
        assert_eq!(e.full_name("minecraft:sharpness", 1).0, "sharpness I");
        let levels = vec![
            (Arc::from("minecraft:unbreaking"), 3),
            (Arc::from("minecraft:mending"), 1),
            (Arc::from("minecraft:sharpness"), 2),
        ];
        let lines: Vec<String> = e.tooltip(&levels).into_iter().map(|l| l.0).collect();
        assert_eq!(lines, ["sharpness II", "unbreaking III", "mending"]);
        assert!(!e.compatible("minecraft:sharpness", "minecraft:smite"));
        assert!(e.compatible("minecraft:sharpness", "minecraft:unbreaking"));
    }

    #[test]
    fn high_enchantment_names_keep_the_untranslated_key() {
        let mut e = sample();
        assert_eq!(
            e.full_name_in(None, "minecraft:sharpness", 255).0,
            "sharpness enchantment.level.255"
        );
        // A pack may supply names beyond vanilla's I through X, including
        // the English fallback used when no client language is loaded.
        Arc::make_mut(&mut e.lang).insert("enchantment.level.11".into(), "XI".into());
        assert_eq!(
            e.full_name_in(None, "minecraft:sharpness", 11).0,
            "sharpness XI"
        );
    }

    /// A server's data-pack enchantment the game lacks is named by the
    /// `description` it sent (`Enchantment.getFullname`), with the level
    /// numeral unless both the level and the maximum are 1; the game's own
    /// entries keep their tables.
    #[test]
    fn synced_entries_name_themselves() {
        let e = sample();
        assert_eq!(e.full_name("enchex:drill", 2).0, "enchex:drill II");
        let drill = json!({"description":{"text":"Drill"},"max_level":3,"supported_items":"#minecraft:enchantable/mining"});
        let hex = json!({"description":"Hex","max_level":1});
        let other = json!({"description":{"text":"Other"},"max_level":5});
        let synced = e
            .with_entries([
                ("enchex:drill", &drill),
                ("enchex:hex", &hex),
                ("minecraft:sharpness", &other),
            ])
            .unwrap()
            .unwrap();
        assert_eq!(synced.full_name("enchex:drill", 2).0, "Drill II");
        assert_eq!(synced.full_name("enchex:drill", 1).0, "Drill I");
        assert_eq!(synced.full_name("enchex:hex", 1).0, "Hex");
        assert_eq!(synced.full_name("minecraft:sharpness", 1).0, "sharpness I");
        assert_eq!(synced.list.len(), e.list.len() + 2);
        // Nothing new: the game's table stays in use.
        assert!(
            e.with_entries([("minecraft:sharpness", &other)])
                .unwrap()
                .is_none()
        );
    }

    /// The enchantment's name and its level come from the selected language,
    /// with the English name loaded above as the fallback.
    #[test]
    fn names_follow_the_language() {
        struct Mem(FxHashMap<String, Vec<u8>>); // LOOKUP
        impl sunrise_game_data::lang::ResourceSource for Mem {
            fn read(&self, path: &str) -> Option<Vec<u8>> {
                self.0.get(path).cloned()
            }
        }
        let ru = Mem([(
            "assets/minecraft/lang/ru_ru.json".to_owned(),
            r#"{"enchantment.minecraft.sharpness":"Острота","enchantment.level.5":"V"}"#
                .as_bytes()
                .to_vec(),
        )]
        .into_iter()
        .collect());
        let ru = sunrise_game_data::lang::Language::load(&[&ru], "ru_ru");
        let e = sample();
        assert_eq!(
            e.full_name_in(Some(&ru), "minecraft:sharpness", 5).0,
            "Острота V"
        );
        // mending carries no key in the fixture: the English name stays.
        assert_eq!(
            e.full_name_in(Some(&ru), "minecraft:mending", 1).0,
            "mending"
        );
    }
}

#[cfg(test)]
mod ignite_tests {
    use super::*;
    use serde_json::json;
    use sunrise_core::random::LegacyRandom;

    #[test]
    fn false_conditions_do_not_suppress_enchantment_tag_operations() {
        let root = std::env::temp_dir().join(format!(
            "sunrise-enchantment-tag-conditions-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(root.join("data/minecraft/tags/enchantment")).unwrap();
        let entries = root.join("data/minecraft/enchantment");
        std::fs::create_dir_all(&entries).unwrap();
        for id in ["sharpness", "smite"] {
            std::fs::write(entries.join(format!("{id}.json")), "{}").unwrap();
        }
        std::fs::write(root.join("items.json"), "{}").unwrap();
        std::fs::write(root.join("data/minecraft/tags/enchantment/conditional.json"), json!({"neoforge:conditions":[{"type":"neoforge:never"}],"values":["minecraft:sharpness"]}).to_string()).unwrap();
        let files = vec![("tags/minecraft:enchantment/conditional".into(), vec![json!({"neoforge:conditions":[{"type":"neoforge:never"}],"values":["minecraft:smite"],"remove":["minecraft:sharpness"]}).to_string().into_bytes()])];
        let defaults = sunrise_world::item_defaults::read(&root).unwrap();
        let base = Enchantments::load(&root, &defaults).unwrap();
        assert_eq!(
            base.tag("minecraft:conditional")
                .iter()
                .map(|id| id.as_ref())
                .collect::<Vec<_>>(),
            ["minecraft:sharpness"]
        );
        let loaded = Enchantments::load_with(
            &root,
            &sunrise_world::loot::PackOverlay::new(&files),
            &defaults,
        )
        .unwrap();
        assert_eq!(
            loaded
                .tag("minecraft:conditional")
                .iter()
                .map(|id| id.as_ref())
                .collect::<Vec<_>>(),
            ["minecraft:smite"]
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    /// Fire Aspect as the data pack has it: 4 seconds per level.
    fn registry() -> Enchantments {
        let fire_aspect = Enchantment {
            id: Arc::from("minecraft:fire_aspect"),
            description: "fire_aspect".into(),
            description_key: String::new(),
            description_text: sunrise_game_data::text::Text::literal("fire_aspect"),
            max_level: 2,
            weight: 2,
            anvil_cost: 4,
            min_cost: Cost::parse(&json!({"base":10,"per_level_above_first":20})),
            max_cost: Cost::parse(&json!({"base":60,"per_level_above_first":20})),
            supported: vec![],
            primary: None,
            exclusive: FxHashSet::default(),
            slots: vec![],
            effects: json!({"minecraft:post_attack":[{"effect":{"type":"minecraft:ignite","duration":{"type":"minecraft:linear","base":4.0,"per_level_above_first":4.0}},"enchanted":"attacker","affected":"victim"}]}),
        };
        let index = [(fire_aspect.id.clone(), 0)].into_iter().collect();
        Enchantments {
            list: vec![fire_aspect],
            index,
            ..Default::default()
        }
    }

    #[test]
    fn damage_source_properties_match_source_and_direct_entities() {
        let e = super::tests::sample();
        let mut random = LegacyRandom::new(0);
        let predicate = |field: &str, kind: &str| {
            json!({
                "type": "minecraft:damage_source_properties",
                "predicate": {field: {"minecraft:entity_type": kind}}
            })
        };
        let source_zombie = predicate("source_entity", "minecraft:zombie");
        let direct_player = predicate("direct_entity", "minecraft:player");
        let none = EffectContext {
            damage_type: Some("minecraft:generic"),
            ..Default::default()
        };
        assert_eq!(
            e.condition(&source_zombie, 1, &none, &mut random),
            Ok(false),
            "source_entity requires an attacker"
        );
        assert_eq!(
            e.condition(&direct_player, 1, &none, &mut random),
            Ok(false),
            "direct_entity requires a direct attacker"
        );
        let hit = EffectContext {
            damage_type: Some("minecraft:generic"),
            attacker: Some("minecraft:zombie"),
            direct_attacker: Some("minecraft:player"),
            ..Default::default()
        };
        assert_eq!(e.condition(&source_zombie, 1, &hit, &mut random), Ok(true));
        assert_eq!(e.condition(&direct_player, 1, &hit, &mut random), Ok(true));
        assert_eq!(
            e.condition(
                &predicate("direct_entity", "minecraft:zombie"),
                1,
                &hit,
                &mut random
            ),
            Ok(false),
            "the direct entity is evaluated separately from the source"
        );
        let legacy = json!({
            "type": "minecraft:damage_source_properties",
            "predicate": {"source_entity": {"type": "minecraft:zombie"}}
        });
        assert!(
            e.condition(&legacy, 1, &hit, &mut random).is_err(),
            "non-26.3 sub-predicate key `type` must fail instead of silently matching"
        );
    }

    #[test]
    fn time_check_reads_the_level_clock_the_context_carries() {
        fn held(clocks: &ClockValues) -> EffectContext<'_> {
            EffectContext {
                clocks: Some(clocks),
                ..Default::default()
            }
        }
        let e = super::tests::sample();
        let mut random = LegacyRandom::new(0);
        let layout = ClockLayout::builtin();
        let at = |overworld: i64| {
            let totals: Arc<[i64]> = layout
                .ids()
                .map(|id| {
                    if id == sunrise_world::loot::access::ClockId::OVERWORLD {
                        overworld
                    } else {
                        0
                    }
                })
                .collect();
            ClockValues::new(Arc::clone(&layout), totals).unwrap()
        };
        let daytime = json!({
            "type": "minecraft:time_check", "clock": "minecraft:overworld",
            "period": 24000, "value": {"min": 0, "max": 12000}
        });
        let at_zero = json!({
            "type": "minecraft:time_check", "clock": "minecraft:overworld",
            "value": {"min": 0, "max": 0}
        });
        let (noon, night, midnight_zero) = (at(30_000), at(18_000), at(0));
        assert_eq!(
            e.condition(&daytime, 1, &held(&noon), &mut random),
            Ok(true)
        );
        assert_eq!(
            e.condition(&daytime, 1, &held(&night), &mut random),
            Ok(false)
        );
        assert_eq!(
            e.condition(&at_zero, 1, &held(&midnight_zero), &mut random),
            Ok(true)
        );
        assert_eq!(
            e.condition(&at_zero, 1, &held(&noon), &mut random),
            Ok(false)
        );
    }

    #[test]
    fn time_check_binds_a_declared_clock_and_reads_its_live_total() {
        fn held(clocks: &ClockValues) -> EffectContext<'_> {
            EffectContext {
                clocks: Some(clocks),
                ..Default::default()
            }
        }
        let e = super::tests::sample();
        let mut random = LegacyRandom::new(0);
        let layout = ClockLayout::new([Box::<str>::from("test:custom")]);
        let at = |custom: i64| {
            let totals: Arc<[i64]> = layout
                .ids()
                .map(|id| {
                    if layout.name(id) == "test:custom" {
                        custom
                    } else {
                        0
                    }
                })
                .collect();
            ClockValues::new(Arc::clone(&layout), totals).unwrap()
        };
        let window = json!({
            "type": "minecraft:time_check", "clock": "test:custom",
            "value": {"min": 100, "max": 200}
        });
        let (inside, outside) = (at(150), at(300));
        assert_eq!(
            e.condition(&window, 1, &held(&inside), &mut random),
            Ok(true)
        );
        assert_eq!(
            e.condition(&window, 1, &held(&outside), &mut random),
            Ok(false)
        );
        assert!(
            e.condition(&window, 1, &EffectContext::default(), &mut random)
                .is_err(),
            "a clock the level does not declare is refused at bind"
        );
    }

    #[test]
    fn unknown_and_malformed_conditions_return_errors() {
        let e = super::tests::sample();
        let ctx = EffectContext::default();
        let mut random = LegacyRandom::new(0);
        for bad in [
            json!({"type": "minecraft:not_a_real_condition"}),
            json!({"type": "minecraft:block_state_property", "block": "minecraft:stone"}),
            json!({"condition": "minecraft:weather_check", "raining": true}),
            json!({"type": "minecraft:entity_properties", "predicate": {}}),
            json!(null),
        ] {
            assert!(
                e.condition(&bad, 1, &ctx, &mut random).is_err(),
                "expected error for {bad}"
            );
        }
    }

    #[test]
    fn vanilla_enchantment_conditions_evaluate_through_kp1() {
        let e = super::tests::sample();
        let mut random = LegacyRandom::new(0);

        let storm = json!({
            "type": "minecraft:all_of",
            "terms": [
                {"type": "minecraft:weather_check", "thundering": true},
                {"type": "minecraft:inverted", "term": {"type": "minecraft:weather_check", "raining": false}}
            ]
        });
        let thundering = EffectContext {
            weather: Some((true, true)),
            ..Default::default()
        };
        let dry = EffectContext {
            weather: Some((false, false)),
            ..Default::default()
        };
        assert_eq!(e.condition(&storm, 1, &thundering, &mut random), Ok(true));
        assert_eq!(e.condition(&storm, 1, &dry, &mut random), Ok(false));

        let wind_burst = json!({
            "type": "minecraft:entity_properties",
            "entity": "direct_attacker",
            "predicate": {
                "minecraft:flags": {"is_flying": false},
                "minecraft:movement": {"fall_distance": {"min": 1.5}}
            }
        });
        let mace_drop = EffectContext {
            direct_attacker: Some("minecraft:player"),
            direct_motion: Some((2.0, false)),
            ..Default::default()
        };
        let flying_drop = EffectContext {
            direct_attacker: Some("minecraft:player"),
            direct_motion: Some((2.0, true)),
            ..Default::default()
        };
        assert_eq!(
            e.condition(&wind_burst, 1, &mace_drop, &mut random),
            Ok(true)
        );
        assert_eq!(
            e.condition(&wind_burst, 1, &flying_drop, &mut random),
            Ok(false)
        );

        let frost_walker = json!({
            "type": "minecraft:all_of",
            "terms": [
                {"type": "minecraft:entity_properties", "entity": "this", "predicate": {"minecraft:flags": {"is_on_ground": true}}},
                {"type": "minecraft:inverted", "term": {"type": "minecraft:entity_properties", "entity": "this", "predicate": {"minecraft:vehicle": {}}}}
            ]
        });
        let walking = EffectContext {
            this: Some("minecraft:player"),
            grounded: Some(true),
            riding: false,
            ..Default::default()
        };
        let mounted = EffectContext {
            riding: true,
            ..walking
        };
        assert_eq!(
            e.condition(&frost_walker, 1, &walking, &mut random),
            Ok(true)
        );
        assert_eq!(
            e.condition(&frost_walker, 1, &mounted, &mut random),
            Ok(false)
        );

        let active_check = json!({"type": "minecraft:enchantment_active_check", "active": true});
        let active_ctx = EffectContext {
            enchantment_active: Some(true),
            ..Default::default()
        };
        assert_eq!(
            e.condition(&active_check, 1, &active_ctx, &mut random),
            Ok(true)
        );

        let thorns = json!({
            "type": "minecraft:random_chance",
            "chance": {
                "type": "minecraft:enchantment_level",
                "amount": {"type": "minecraft:linear", "base": 1.0, "per_level_above_first": 0.0}
            }
        });
        assert_eq!(
            e.condition(&thorns, 3, &EffectContext::default(), &mut random),
            Ok(true)
        );
    }

    #[test]
    fn damage_immunity_requires_the_matching_attacker() {
        use std::sync::Arc;

        let definition = json!({
            "description": "Zombie ward",
            "max_level": 1,
            "weight": 1,
            "anvil_cost": 0,
            "supported_items": "#minecraft:enchantable/foot_armor",
            "effects": {"minecraft:damage_immunity": [{
                "requirements": {
                    "type": "minecraft:damage_source_properties",
                    "predicate": {"source_entity": {
                        "minecraft:entity_type": "minecraft:zombie"
                    }}
                }
            }]}
        });
        let table = super::tests::sample()
            .with_entries([("test:zombie_ward", &definition)])
            .unwrap()
            .unwrap();
        let active = [(Arc::<str>::from("test:zombie_ward"), 1)];
        let active = active.iter().map(|(id, level)| (id, *level));
        let mut random = LegacyRandom::new(0);
        let zombie = EffectContext {
            damage_type: Some("minecraft:generic"),
            attacker: Some("minecraft:zombie"),
            ..Default::default()
        };
        assert!(table.is_damage_immune(active, &zombie, &mut random));
        let active = [(Arc::<str>::from("test:zombie_ward"), 1)];
        let active = active.iter().map(|(id, level)| (id, *level));
        let skeleton = EffectContext {
            damage_type: Some("minecraft:generic"),
            attacker: Some("minecraft:skeleton"),
            ..Default::default()
        };
        assert!(!table.is_damage_immune(active, &skeleton, &mut random));
        let active = [(Arc::<str>::from("test:zombie_ward"), 1)];
        let active = active.iter().map(|(id, level)| (id, *level));
        let absent = EffectContext {
            damage_type: Some("minecraft:generic"),
            ..Default::default()
        };
        assert!(
            !table.is_damage_immune(active, &absent, &mut random),
            "a source_entity requirement fails when the attacker is absent"
        );
    }

    #[test]
    fn a_source_entity_requirement_gates_a_damage_effect() {
        let definition = json!({
            "description": "Zombie bane",
            "max_level": 1,
            "weight": 1,
            "anvil_cost": 0,
            "supported_items": "#minecraft:enchantable/sword",
            "effects": {"minecraft:damage": [{
                "effect": {"type": "minecraft:add", "value": 2.0},
                "requirements": {
                    "type": "minecraft:damage_source_properties",
                    "predicate": {"source_entity": {
                        "minecraft:entity_type": "minecraft:zombie"
                    }}
                }
            }]}
        });
        let table = super::tests::sample()
            .with_entries([("test:zombie_bane", &definition)])
            .unwrap()
            .unwrap();
        let mut sword = ItemStack::new("minecraft:diamond_sword", 1);
        sword.enchant("test:zombie_bane", 1);
        let mut random = LegacyRandom::new(0);
        let zombie = EffectContext {
            damage_type: Some("minecraft:mob_attack"),
            attacker: Some("minecraft:zombie"),
            ..Default::default()
        };
        assert_eq!(
            table.modify_value(Some(&sword), "minecraft:damage", &zombie, &mut random, 0.0),
            2.0
        );
        let skeleton = EffectContext {
            damage_type: Some("minecraft:mob_attack"),
            attacker: Some("minecraft:skeleton"),
            ..Default::default()
        };
        assert_eq!(
            table.modify_value(
                Some(&sword),
                "minecraft:damage",
                &skeleton,
                &mut random,
                0.0
            ),
            0.0
        );
        let absent = EffectContext::default();
        assert_eq!(
            table.modify_value(Some(&sword), "minecraft:damage", &absent, &mut random, 0.0),
            0.0
        );
    }

    #[test]
    fn fire_aspect_ignites_for_four_seconds_a_level() {
        let reg = registry();
        let mut random = LegacyRandom::new(0);
        let ctx = EffectContext {
            this: Some("minecraft:player"),
            ..Default::default()
        };
        let mut fire = |level| {
            let held = [(Arc::from("minecraft:fire_aspect"), level)];
            reg.ignite_seconds(&held, &ctx, &mut random)
        };
        assert_eq!(fire(1) * 20.0, 80.0);
        assert_eq!(fire(2) * 20.0, 160.0);
        assert_eq!(reg.ignite_seconds(&[], &ctx, &mut random), 0.0);
    }
}
