//! Loot tables: `LootTable.fill` for chest-style loot tables (pools,
//! weighted entries, nested tables, item modifiers and conditions, the
//! stack splitter and the slot shuffle) and `LootTable.getRandomItems` for
//! entity loot (the victim, its killer, the damage source and the last
//! player to hurt it), with vanilla's random draw order.
//!
//! Items keep their id, count, damage, enchantments and potion. Exploration
//! maps are kept as found (structure search is not run); conditions that
//! need an entity, tool or damage source fail when the context has none, as
//! they do for containers.
mod component_validation;
mod fill;
pub mod global_modifiers;
mod location;
pub use location::{
    LootLocation, block_entity_matches, components_match, location_offset, location_offset_tag,
    reads_block_entity,
};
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
#[path = "loot_query.rs"]
mod query_context;
mod root;
#[path = "loot_types.rs"]
pub mod types;
mod views;
pub use fill::ContainerLootContext;
pub use query::LootAbilityTool;
pub use views::LootStacks;
#[path = "loot/tags.rs"]
mod loot_tags;
pub use loot_tags::{ItemTagNames, LootTags};

/// Ordered tag bindings for a single registry, keyed by tag ID.
pub type RegistryTags = HashMap<String, Vec<String>>;
use serde_json::Value;
use std::{
    collections::{BTreeMap, HashMap},
    fs, io,
    path::Path,
    sync::{Arc, Mutex, Weak},
};
use sunrise_core::{
    identifier::Identifier,
    random::{LegacyRandom, RandomSource},
};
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

/// Raw files a world's data packs add over the game's own data, by
/// `<kind>/<ns>:<path>` (a `recipe/minecraft:stick` key names the file
/// `data/minecraft/recipe/stick.json`), each id's files in pack order.
/// `datapack::DataStore.files` is the source; the content tables merge these
/// over what they read from the resource root, the way
/// `SimpleJsonResourceReloadListener` and `TagLoader` layer a pack stack.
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
    /// A pack view with the built-in package only. Engine-owned server loads
    /// supply their captured `conditions` explicitly instead.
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
    /// The overlay's tag files of one registry, over every namespace: the
    /// keys are `tags/<ns>:<registry>/<path>`, and the yielded id is the
    /// tag id `<ns>:<path>` the game's own tags are keyed by
    /// (`TagLoader`'s ids).
    pub fn tag_kind(&self, registry: &str) -> impl Iterator<Item = (String, &Vec<Vec<u8>>)> {
        let prefix = format!("{registry}/");
        self.files.iter().filter_map(move |(key, files)| {
            let rest = key.strip_prefix("tags/")?;
            let (ns, path) = rest.split_once(':')?;
            let path = path.strip_prefix(&prefix)?;
            Some((format!("{ns}:{path}"), files))
        })
    }
    /// The last pack's file for an id, which is the one
    /// `ResourceManager.listMatchingResources` hands out.
    pub fn top(files: &[Vec<u8>]) -> &[u8] {
        files.last().map(Vec::as_slice).unwrap_or_default()
    }
}

/// Engine readers and editors for live loot parameters, candidates and output lists.
pub use mod_api::__private::{
    LootListAccess, LootStackAccess, LootStackEditAccess, LootToolAccess,
};
pub use mod_api::{ExplorationMap as ApiExplorationMap, LootBlockView, LootExplorationView};

/// Parameters borrowed from either evaluator for the duration of a loot operation.
/// Randomness is lent separately from these immutable inputs.
#[derive(Clone, Copy, Default)]
pub struct LootContext<'a> {
    /// First id wins; the root sets it after nested rolls and before global modifiers.
    pub queried_table_id: Option<&'a str>,
    /// The queried stack, shared by nested rolls.
    pub queried_stack: Option<&'a LootStack>,
    /// `THIS_ENTITY`, when supplied.
    pub entity: Option<&'a LootEntity>,
    /// `DAMAGE_SOURCE`, when supplied.
    pub damage: Option<&'a LootDamage>,
    /// `LAST_DAMAGE_PLAYER`, when supplied.
    pub player: Option<&'a LootEntity>,
    /// `INTERACTING_ENTITY`, when supplied.
    pub interacting_entity: Option<&'a LootEntity>,
    /// `TOOL`, when supplied.
    pub tool: Option<&'a dyn LootToolAccess>,
    /// `BLOCK_STATE` for a block or block-interaction roll.
    pub block: Option<LootBlockView<'a>>,
    /// `LootContext.getLuck`.
    pub luck: f32,
    /// The biome the roll is in, if supplied.
    pub biome: Option<&'a str>,
    /// The roll's already scoped origin, block entity and level, if supplied.
    pub place: Option<&'a LootPlace>,
}

/// One generated item stack.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LootStack {
    pub item: String,
    pub count: i32,
    pub damage: i32,
    pub enchantments: Vec<(String, i32)>,
    pub potion: Option<String>,
    /// Set by exploration_map (the map_id component of a found map).
    pub map: bool,
    /// The search an exploration_map function asked for, left to the game
    /// (it needs the level's structures and maps).
    pub exploration: Option<Box<ExplorationMap>>,
    /// Set by set_ominous_bottle_amplifier.
    pub ominous_amplifier: Option<i32>,
    /// Added by set_stew_effect (the `suspicious_stew_effects` component):
    /// (effect id, duration in ticks).
    pub stew_effects: Vec<(String, i32)>,
    /// Set by set_name: (`custom_name` or `item_name`, the text component).
    pub names: Vec<(String, Value)>,
    /// Ordered component patches. None removes a component; repeated IDs apply in order.
    pub components: Vec<(String, Option<Tag>)>,
}
/// `ExplorationMapFunction`'s settings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExplorationMap {
    /// A structure tag, without `#`.
    pub destination: String,
    pub decoration: String,
    pub zoom: u8,
    pub search_radius: i32,
    pub skip_existing_chunks: bool,
}
impl ExplorationMap {
    /// The function's fields with their codec defaults (`DEFAULT_DESTINATION`
    /// on_treasure_maps, `DEFAULT_DECORATION` mansion, zoom 2, radius 50,
    /// skipping known structures).
    pub fn from_json(f: &Value) -> Self {
        Self {
            destination: f["destination"]
                .as_str()
                .unwrap_or("#minecraft:on_treasure_maps")
                .trim_start_matches('#')
                .to_owned(),
            decoration: f["decoration"]
                .as_str()
                .unwrap_or("minecraft:mansion")
                .to_owned(),
            zoom: f["zoom"].as_u64().unwrap_or(2) as u8,
            search_radius: int_value(&f["search_radius"]).unwrap_or(50) as i32,
            skip_existing_chunks: f["skip_existing_chunks"].as_bool().unwrap_or(true),
        }
    }
}
impl LootStack {
    fn new(item: &str) -> Self {
        Self {
            item: item.to_owned(),
            count: 1,
            damage: 0,
            enchantments: Vec::new(),
            potion: None,
            map: false,
            exploration: None,
            ominous_amplifier: None,
            stew_effects: Vec::new(),
            names: Vec::new(),
            components: Vec::new(),
        }
    }
    pub fn is_empty(&self) -> bool {
        self.count <= 0 || self.item == "minecraft:air"
    }
    /// `ItemStack.getCount`: 0 for an empty stack.
    pub fn get_count(&self) -> i32 {
        if self.is_empty() { 0 } else { self.count }
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct ItemFacts {
    max_stack: i32,
    max_damage: i32,
    enchantable: Option<i32>,
}
#[derive(Debug)]
struct Enchantment {
    name: String,
    supported: Value,
    primary: Option<Value>,
    exclusive: Value,
    max_level: i32,
    weight: i32,
    min_cost: (i32, i32),
    max_cost: (i32, i32),
    /// `slots`: the equipment slot groups the enchantment works in.
    slots: Vec<String>,
    /// `effects` (equipment_drops and others).
    effects: Arc<Value>,
}
impl Enchantment {
    fn min_cost(&self, level: i32) -> i32 {
        self.min_cost.0 + self.min_cost.1 * (level - 1)
    }
    fn max_cost(&self, level: i32) -> i32 {
        self.max_cost.0 + self.max_cost.1 * (level - 1)
    }
}

#[path = "loot/holder_sets.rs"]
mod holder_sets;

/// Loot tables, items, enchantments and the tags they reference.
pub struct LootData {
    holder_sets: Arc<holder_sets::Binding>,
    bindings: types::Bindings,
    component_defaults: Arc<HashMap<String, Compound>>,
    copies_entity_nbt: bool,
    tables: Arc<LootTables>,
    global_modifiers: Arc<global_modifiers::GlobalLootModifiers>,
    modifiers: Arc<HashMap<String, Value>>,
    predicates: Arc<HashMap<String, Value>>,
    slot_sources: HashMap<String, Value>,
    items: HashMap<String, ItemFacts>,
    /// Enchantments in registry (identifier) order.
    enchantments: Vec<Enchantment>,
    /// Part answers resolved for this world registry snapshot, shared in meaning with
    /// the items engine's selection table, never with another world's answers.
    primary_answers: crate::enchantment_answers::AnswerTable,
    support_answers: crate::enchantment_answers::AnswerTable,
    /// Bound tags by registry and tag ID.
    tags: Arc<loot_tags::BoundTags>,
    item_tag_names: Option<ItemTagNames>,
    /// The bound damage type registry's names, sorted, for `LootTags::damage_type_in_tag`.
    damage_types: Vec<String>,
    /// Smelting recipes in recipe id order: (ingredient, result, result count).
    smelting: Vec<(Value, String, i32)>,
}

/// An entity a loot context names (`this`, `attacker`, `direct_attacker`,
/// `attacking_player`): the facts entity predicates read.
#[derive(Clone, Debug, Default)]
pub struct LootEntity {
    /// Entity type id (`minecraft:zombie`).
    pub kind: String,
    /// A `LivingEntity` (has equipment and enchantment levels).
    pub living: bool,
    /// `Entity.isOnFire` (fire-immune entities never are).
    pub on_fire: bool,
    pub baby: bool,
    /// The entity it rides (`getVehicle`).
    pub vehicle: Option<Box<LootEntity>>,
    /// `AbstractCubeMob.getSize`.
    pub cube_size: Option<i32>,
    /// A sheep's colour name and whether it is sheared.
    pub sheep: Option<(String, bool)>,
    /// A raider: whether it is a captain (wears the ominous banner).
    pub captain: Option<bool>,
    /// A frog's variant id (`minecraft:warm`).
    pub frog_variant: Option<String>,
    /// A chicken's variant id (`minecraft:warm`).
    pub chicken_variant: Option<String>,
    /// A charged creeper (`Creeper.isPowered`).
    pub powered: bool,
    /// Worn and held items by `EquipmentSlot` name (mainhand, offhand,
    /// feet, legs, chest, head, body, saddle).
    pub equipment: Vec<(String, LootStack)>,
    /// Components exposed by this entity as a loot source.
    pub components: Compound,
    /// The canonical entity tag used by NBT predicates, when the caller has its live state.
    pub nbt: Option<Arc<Tag>>,
}
impl LootEntity {
    pub fn new(kind: &str) -> Self {
        Self {
            kind: kind.to_owned(),
            living: true,
            ..Self::default()
        }
    }
    pub fn item(&self, slot: &str) -> Option<&LootStack> {
        self.equipment
            .iter()
            .find(|(s, i)| s == slot && !i.is_empty())
            .map(|(_, i)| i)
    }
}
/// A `DamageSource`: its damage type and the entities behind it.
#[derive(Clone, Debug)]
pub struct LootDamage {
    /// Damage type id (`minecraft:player_attack`).
    pub kind: String,
    /// `getEntity`: the attacker (the shooter of a projectile).
    pub source: Option<LootEntity>,
    /// `getDirectEntity`: the projectile, or the attacker itself.
    pub direct: Option<LootEntity>,
    /// `DamageSource.isDirect`: both handles named the same entity, or both were absent.
    pub is_direct: bool,
}
/// The parameters of `LivingEntity.dropFromLootTable`.
#[derive(Clone, Debug, Default)]
pub struct EntityLootParams {
    pub this: LootEntity,
    pub damage: Option<LootDamage>,
    /// `LAST_DAMAGE_PLAYER`: set when a player killed the entity.
    pub player: Option<LootEntity>,
    /// The killing player's luck.
    pub luck: f32,
    /// `ATTACKING_ENTITY` when the roll has no damage source to name it: a
    /// fishing hook's owner.
    pub attacker: Option<LootEntity>,
}
impl EntityLootParams {
    /// The ENTITY parameters of `LivingEntity.dropFromLootTable`. The last damage player
    /// supplies luck; the attacking and direct entities come from the damage source.
    pub fn death(
        this: LootEntity,
        damage: Option<LootDamage>,
        credit: Option<(LootEntity, f32)>,
    ) -> Self {
        let (player, luck) = credit.map_or((None, 0.0), |(player, luck)| (Some(player), luck));
        Self {
            this,
            damage,
            player,
            luck,
            attacker: None,
        }
    }
}
/// The most a table's read of an enchantment level counts as. A mod can answer
/// any level, and what it answers drives loops: a stack of that size splits one
/// stack at a time, and a binomial bonus draws once a level. `ItemEnchantments`
/// keeps vanilla's levels to 255, so vanilla's rolls never reach this.
pub const MAX_LOOT_LEVEL: i32 = 1024;
/// What a roll asks when it reads an attacker's enchantment level (NeoForge's
/// `EnchantedEntityLootEvent`): given the roll's random, the enchantment's id
/// and the level, the level to use. The random is the roll's own: whoever
/// answers can put it back in its home first, so draws made meanwhile keep
/// their order.
pub type EnchantedLevel<'a, R> = dyn FnMut(&mut R, &str, i32) -> i32 + 'a;
/// `EquipmentSlot.VALUES` order.
pub const EQUIPMENT_SLOTS: [&str; 8] = [
    "mainhand", "offhand", "feet", "legs", "chest", "head", "body", "saddle",
];
/// `EquipmentSlotGroup.test`.
fn slot_in_group(slot: &str, group: &str) -> bool {
    match group {
        "any" => true,
        "hand" => slot == "mainhand" || slot == "offhand",
        "armor" => matches!(slot, "feet" | "legs" | "chest" | "head" | "body"),
        _ => slot == group,
    }
}
/// The item a recipe's `result` names. `ItemStackTemplate.CODEC` and `TransmuteResult.CODEC`
/// read a stack's fields (`id`, `count`, `components`) or, as their alternative, a bare item id
/// (`Item.CODEC`): `"result": {"id": "mod:item"}` and `"result": "mod:item"` are the same item.
/// None for a stack without an `id` and for anything else, such as the `item` key of older
/// versions.
pub fn recipe_result_id(result: &Value) -> Option<&str> {
    match result {
        Value::String(id) => Some(id),
        Value::Object(fields) => fields.get("id")?.as_str(),
        _ => None,
    }
}
/// `LevelBasedValue.calculate`.
pub fn level_value(v: &Value, level: i32) -> f32 {
    match v {
        Value::Number(n) => n.as_f64().unwrap_or(0.) as f32,
        Value::Object(_) => match v["type"].as_str().unwrap_or("") {
            "minecraft:linear" => {
                level_value(&v["base"], level)
                    + level_value(&v["per_level_above_first"], level) * (level - 1) as f32
            }
            "minecraft:constant" => level_value(&v["value"], level),
            "minecraft:clamped" => {
                let value = level_value(&v["value"], level);
                let min = v["min"].as_f64().unwrap_or(0.) as f32;
                let max = v["max"].as_f64().unwrap_or(0.) as f32;
                value.clamp(min, max)
            }
            "minecraft:fraction" => {
                level_value(&v["numerator"], level) / level_value(&v["denominator"], level)
            }
            "minecraft:levels_squared" => {
                (level * level) as f32 + v["added"].as_f64().unwrap_or(0.) as f32
            }
            "minecraft:lookup" => {
                let values = v["values"].as_array().map_or(&[][..], Vec::as_slice);
                match values.get((level - 1).max(0) as usize) {
                    Some(x) if level >= 1 => x.as_f64().unwrap_or(0.) as f32,
                    _ => level_value(&v["fallback"], level),
                }
            }
            _ => 0.,
        },
        _ => 0.,
    }
}
/// `MinMaxBounds.Ints.matches` (a number or `{min, max}`).
/// `CustomDataPredicate` (`NbtPredicate.matches`): `pattern` is a typed
/// subset of the stack's custom data (`CustomData.matchedBy`,
/// `NbtUtils.compareNbt(pattern, data, true)`), and a stack without custom
/// data has `{}`. The pattern is SNBT, as data packs write it, or a JSON
/// object (`TagParser.LENIENT_CODEC`); one that is not a compound matches
/// nothing, where vanilla refuses to load the table.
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
/// A tag written in a data pack's JSON: SNBT text read whole, or JSON as
/// DataFixerUpper's `JsonOps.convertTo(NbtOps)` turns it into NBT (whole
/// numbers in the smallest of byte, short, int and long; others a float
/// when exact, else a double; booleans as bytes).
pub fn nbt_predicate_tag(value: &Value) -> Option<Tag> {
    match value {
        Value::String(text) => {
            let (tag, used) = sunrise_core::nbt::parse_snbt(text).ok()?;
            text[used..].trim().is_empty().then_some(tag)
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
fn int_bounds(v: &Value, value: i32) -> bool {
    match v {
        Value::Null => true,
        Value::Number(n) => number::int_value(n) == i64::from(value),
        Value::Object(o) => {
            o.get("min")
                .and_then(int_value)
                .is_none_or(|m| i64::from(value) >= m)
                && o.get("max")
                    .and_then(int_value)
                    .is_none_or(|m| i64::from(value) <= m)
        }
        _ => false,
    }
}

/// `ListOperation`: the list a `set_*` function's `values` and `mode` ask
/// for over the list the component already had - `replace_all`,
/// `replace_section` (`offset` and an optional `size`, default the new
/// values'), `insert` at `offset`, or `append`. An offset past the end is
/// logged and changes nothing in vanilla; it does the same here.
fn list_operation<T: Clone>(
    spec: &Value,
    existing: Vec<T>,
    mut draw: impl FnMut(&Value) -> T,
) -> Vec<T> {
    let values: Vec<T> = (spec["values"].as_array().into_iter().flatten())
        .map(&mut draw)
        .collect();
    let offset = int_value(&spec["offset"]).unwrap_or(0).max(0) as usize;
    // A section replacement or an insertion past the end is logged and ignored.
    let fits = offset <= existing.len();
    match spec["mode"].as_str().unwrap_or("replace_all") {
        "append" => existing.into_iter().chain(values).collect(),
        "insert" if fits => {
            let mut out = existing;
            let tail = out.split_off(offset);
            out.extend(values);
            out.extend(tail);
            out
        }
        "replace_section" if fits => {
            let mut out = existing;
            let size = int_value(&spec["size"]).map_or(values.len(), |s| s.max(0) as usize);
            let tail = out.split_off((offset + size).min(out.len()));
            out.truncate(offset);
            out.extend(values);
            out.extend(tail);
            out
        }
        "insert" | "replace_section" => existing,
        // `replace_all`, and a mode the codec refuses
        _ => values,
    }
}

/// A JSON scalar at an INT position, using the same narrowing as load validation.
fn int_value(v: &Value) -> Option<i64> {
    v.as_number().map(number::int_value)
}

/// `data/<ns>/<kind>/` of every namespace, as `ns:path`: vanilla's, and in
/// a content mods' root theirs (docs/modpacks.md), whose chests name their
/// own loot tables.
#[path = "loot_conditions.rs"]
mod loot_conditions;
use loot_conditions::overlay_map;
#[path = "loot_copy.rs"]
pub mod copy;
pub use copy::{LootLevel, LootPlace, current_native_loot_place, with_native_loot_place};
#[path = "loot_item_predicates.rs"]
pub mod item_predicates;
mod predicates;
pub use predicates::load_predicates;

/// Loot tables by id. Each is kept as its JSON text and read into a [`Value`]
/// the first time it is rolled: of vanilla's ~1,450 tables a game rolls a
/// few, and as `Value`s they took ~7 MB for 0.6 MB of JSON. Every table was
/// read whole when it loaded, so reading it again cannot fail.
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

/// The loot tables of every namespace in `root`'s `data/`, with `overlay`'s
/// over them. Shared while one is alive: `Items` and [`LootData`] of the
/// same root and packs hold one map, not a copy each (7 MB). The key holds
/// the packs' bytes and each root file's size and modification time, so a
/// table changed on disk is read again rather than taken from a held map.
pub fn shared_tables(root: &Path, overlay: &PackOverlay) -> io::Result<Arc<LootTables>> {
    static LOADED: Mutex<Vec<(u64, Weak<LootTables>)>> = Mutex::new(Vec::new());
    let key = {
        use std::hash::{DefaultHasher, Hash, Hasher};
        let mut hasher = DefaultHasher::new();
        root.hash(&mut hasher);
        if let Ok(metadata) = root.join("registries.json").metadata() {
            metadata.len().hash(&mut hasher);
            metadata.modified().ok().hash(&mut hasher);
        }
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
    refuse(refused_entries("loot table", &tables, validate_loot_table))?;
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

/// A native mod's hook point (docs/modding/src/how-to/native-mods.md), declared in `hooks/` with the game's:
/// the loot table `id` (`minecraft:chests/simple_dungeon`, `minecraft:blocks/stone`,
/// `minecraft:entities/zombie`) as it loads, its JSON after the data packs', before anything
/// rolls it (NeoForge's `LootTableLoadEvent`, Fabric's `LootTableEvents.MODIFY`). Add pools to
/// `table["pools"]` or entries to a pool's `entries`, change or replace it (no pools: it drops
/// nothing; keep its `random_sequence` when replacing it, as a mob's table without one drops
/// nothing). Called once per table in id order when the server loads or reloads its data, with the
/// `DataLoadContext` of that owning load (`origin()` is always `ServerDataLoad`: the client never loads
/// loot tables, so the hook never fires there).
#[inline(never)]
pub fn native_loot_table_load(context: &LoadContext, id: &str, table: &mut Value) {
    crate::native_load_hooks::loot_table_load(context, id, table);
}

#[path = "loot/load_resources.rs"]
mod load_resources;
use load_resources::{hash_files, load_kind};

fn cost(v: &Value) -> (i32, i32) {
    (
        v["base"].as_i64().unwrap_or(0) as i32,
        v["per_level_above_first"].as_i64().unwrap_or(0) as i32,
    )
}

/// Selected loot resources awaiting the owning server's load hooks and codec binding.
pub struct LootLoadCandidate {
    data: LootData,
    types: types::Types,
}

impl LootLoadCandidate {
    /// Predicates selected for this generation's advancement criteria.
    pub fn predicates(&self) -> &Arc<HashMap<String, Value>> {
        self.data.predicates()
    }

    pub fn component_defaults(&self) -> &Arc<HashMap<String, Compound>> {
        self.data.component_defaults()
    }

    /// Apply native edits before normalizing and binding the final immutable documents.
    pub fn prepare(
        mut self,
        native: Option<&crate::native_load_context::LoadContext>,
    ) -> io::Result<LootData> {
        self.data.prepare_types(&self.types, native)?;
        Ok(self.data)
    }
}

impl LootData {
    /// Load tables, modifiers, predicates, tags and recipes from `data/`,
    /// and item metadata from the owning load's default-component snapshot.
    /// `overlay` adds a world's data packs over the resource root.
    pub fn load(
        root: &Path,
        overlay: &PackOverlay,
        defaults: &crate::item_defaults::ItemDefaults,
    ) -> io::Result<Self> {
        Self::load_with_types(root, overlay, defaults, types::Types::capture())
    }
    /// Prepare a generation with explicit retained codecs, without a global factory.
    pub fn load_with_types(
        root: &Path,
        overlay: &PackOverlay,
        defaults: &crate::item_defaults::ItemDefaults,
        types: types::Types,
    ) -> io::Result<Self> {
        Self::load_generation(root, overlay, defaults, types, None, &[])?.prepare(None)
    }

    /// Load server loot against its damage catalog, applying native edits, when present,
    /// before binding the immutable generation's rules.
    pub fn load_with_damage(
        root: &Path,
        overlay: &PackOverlay,
        defaults: &crate::item_defaults::ItemDefaults,
        damage: &crate::damage_source::Catalog,
        bound_tags: &[(&str, &RegistryTags)],
        native: Option<&crate::native_load_context::LoadContext>,
    ) -> io::Result<Self> {
        Self::load_candidate_with_damage(root, overlay, defaults, damage, bound_tags)?
            .prepare(native)
    }

    /// Read the server's loot resources while the other dependent registries are staged.
    /// This candidate cannot be rolled until the owner prepares it.
    pub fn load_candidate_with_damage(
        root: &Path,
        overlay: &PackOverlay,
        defaults: &crate::item_defaults::ItemDefaults,
        damage: &crate::damage_source::Catalog,
        bound_tags: &[(&str, &RegistryTags)],
    ) -> io::Result<LootLoadCandidate> {
        Self::load_generation(
            root,
            overlay,
            defaults,
            types::Types::capture(),
            Some(damage),
            bound_tags,
        )
    }

    fn load_generation(
        root: &Path,
        overlay: &PackOverlay,
        defaults: &crate::item_defaults::ItemDefaults,
        types: types::Types,
        damage: Option<&crate::damage_source::Catalog>,
        bound_tags: &[(&str, &RegistryTags)],
    ) -> io::Result<LootLoadCandidate> {
        let mut loaded =
            Self::load_table_candidate(root, overlay, defaults, &types, damage, bound_tags)?;
        let mut recipes = HashMap::new();
        load_kind(&root.join("data"), "recipe", &mut recipes)?;
        overlay_map(overlay, "recipe", &mut recipes);
        refuse(refused_entries(
            "recipe",
            recipes
                .iter()
                .filter(|(_, value)| value["type"] == "minecraft:smelting"),
            |value| crate::item_defaults::validate_stack(&value["result"]),
        ))?;
        let mut ids: Vec<&String> = recipes.keys().collect();
        ids.sort();
        loaded.smelting = ids
            .into_iter()
            .map(|id| &recipes[id])
            .filter(|r| r["type"] == "minecraft:smelting")
            .filter_map(|r| {
                let result = recipe_result_id(&r["result"])?.to_owned();
                let count = r["result"]["count"].as_i64().unwrap_or(1) as i32;
                Some((r["ingredient"].clone(), result, count))
            })
            .collect();
        for (i, (ingredient, _, _)) in loaded.smelting.iter_mut().enumerate() {
            loaded.holder_sets.field(
                &format!("smelting[{i}].ingredient"),
                "item",
                ingredient,
                &loaded.tags,
            )?;
        }
        Ok(LootLoadCandidate {
            data: loaded,
            types,
        })
    }

    /// Prepare shared loot tables, predicates and modifiers for an item catalog.
    /// Recipe decoding belongs to that catalog's crafting consumer, not the
    /// world's independent smelting holder-set reader. The returned snapshot
    /// has no smelting recipes; world evaluation uses `load` / `load_with_types`.
    pub fn load_table_data(
        root: &Path,
        overlay: &PackOverlay,
        defaults: &crate::item_defaults::ItemDefaults,
    ) -> io::Result<Self> {
        let types = types::Types::capture();
        let mut loaded = Self::load_table_candidate(root, overlay, defaults, &types, None, &[])?;
        loaded.prepare_types(&types, None)?;
        Ok(loaded)
    }

    fn load_table_candidate(
        root: &Path,
        overlay: &PackOverlay,
        defaults: &crate::item_defaults::ItemDefaults,
        types: &types::Types,
        damage: Option<&crate::damage_source::Catalog>,
        bound_tags: &[(&str, &RegistryTags)],
    ) -> io::Result<Self> {
        let all = root.join("data");
        let tables = shared_tables(root, overlay)?;
        let modifiers = load_resources::load_ordered_kind(root, overlay, "item_modifier")?;
        let predicates = load_predicates(root, overlay)?;
        let slot_sources = types::load_files(root, overlay, "slot_source", |bytes| {
            serde_json::from_slice(bytes)
        })?;
        let mut refused = refused_entries("item modifier", &modifiers, validate_item_modifier);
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
        let items = defaults
            .entries()
            .iter()
            .map(|(name, c)| {
                (
                    name.clone(),
                    ItemFacts {
                        max_stack: c["minecraft:max_stack_size"].as_i64().unwrap_or(64) as i32,
                        max_damage: c["minecraft:max_damage"].as_i64().unwrap_or(0) as i32,
                        enchantable: c["minecraft:enchantable"]["value"]
                            .as_i64()
                            .map(|v| v as i32),
                    },
                )
            })
            .collect();
        // Every namespace's, as the item tables read them: a content mod's
        // `data/<ns>/enchantment/` lands in the root beside vanilla's.
        let mut raw_enchantments = HashMap::new();
        load_kind(&all, "enchantment", &mut raw_enchantments)?;
        overlay_map(overlay, "enchantment", &mut raw_enchantments);
        let mut names: Vec<&String> = raw_enchantments.keys().collect();
        names.sort();
        let enchantments: Vec<Enchantment> = names
            .into_iter()
            .map(|name| {
                let e = &raw_enchantments[name];
                Enchantment {
                    name: name.clone(),
                    supported: e["supported_items"].clone(),
                    primary: e.get("primary_items").cloned(),
                    exclusive: e.get("exclusive_set").cloned().unwrap_or(Value::Null),
                    max_level: e["max_level"].as_i64().unwrap_or(1) as i32,
                    weight: e["weight"].as_i64().unwrap_or(1) as i32,
                    min_cost: cost(&e["min_cost"]),
                    max_cost: cost(&e["max_cost"]),
                    slots: e["slots"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect(),
                    effects: Arc::new(e["effects"].clone()),
                }
            })
            .collect();
        let binding = holder_sets::Binding::load(root, overlay, &items, &enchantments)?;
        let builtin = crate::tag_layers::builtin_ids(root)?;
        let standalone_damage;
        let damage = match damage {
            Some(damage) => damage,
            None => {
                // Standalone loot fixtures may omit the prepared export, but
                // their pack damage types still enter through the same loader.
                standalone_damage = if root.join("damage-catalog.json").try_exists()? {
                    crate::damage_source::Catalog::load(root, overlay)?
                } else {
                    crate::damage_source::Catalog::default().with_packs(root, overlay)?
                };
                &standalone_damage
            }
        };
        let mut damage_types: Vec<_> = damage
            .entries()
            .map(|(_, definition)| definition.name.clone())
            .collect();
        damage_types.sort();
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
            // `LootTable.LIST_CODEC`'s tags: advancement rewards and the loot table trigger.
            "loot_table",
            // What `location_check`'s `biomes` names.
            "worldgen/biome",
        ] {
            if tags.contains_key(registry) {
                continue;
            }
            let raw = crate::tag_layers::layers(root, registry, overlay)?;
            if matches!(registry, "predicate" | "item_modifier") {
                loot_tags::check_cycles(registry, &raw)?;
            }
            let contains = |id: &str| match registry {
                "item" => items.contains_key(id),
                "block" => builtin.get(registry).is_some_and(|ids| ids.contains(id)),
                "fluid" => builtin.get(registry).map_or_else(
                    || crate::fluid::FluidKind::from_name(id).is_some(),
                    |ids| ids.contains(id),
                ),
                "loot_table" => tables.contains_key(id),
                "predicate" => predicates.contains_key(id),
                "item_modifier" => modifiers.contains_key(id),
                _ => binding.ids(registry).map_or_else(
                    || builtin.get(registry).is_none_or(|ids| ids.contains(id)),
                    |ids| ids.iter().any(|entry| entry == id),
                ),
            };
            tags.insert(
                registry.to_owned(),
                crate::tag_layers::TagLayers::bind(registry, &raw, contains),
            );
        }
        let mut loaded = Self {
            holder_sets: Default::default(),
            copies_entity_nbt: false,
            component_defaults: copy::component_defaults(defaults)
                .map_err(|reason| io::Error::new(io::ErrorKind::InvalidData, reason))?,
            bindings: Default::default(),
            tables,
            global_modifiers: Arc::default(),
            modifiers: Arc::new(modifiers),
            predicates: Arc::new(predicates),
            slot_sources,
            items,
            enchantments,
            primary_answers: Default::default(),
            support_answers: Default::default(),
            item_tag_names: tags.get("item").map(ItemTagNames::bind),
            tags: Arc::new(tags),
            damage_types,
            smelting: Vec::new(),
        };
        binding.snapshot(&mut loaded, types)?;
        // Both enchantment engines bind the same item holder identities before
        // a part can leave an unchanged default out of the shared answer table.
        for enchantment in &mut loaded.enchantments {
            for set in std::iter::once(&mut enchantment.supported).chain(&mut enchantment.primary) {
                let bind = |holder: &mut Value| {
                    if let Value::String(id) = holder {
                        *id = crate::enchantment_answers::canonical_item_holder(id);
                    }
                };
                if let Value::Array(members) = set {
                    members.iter_mut().for_each(bind);
                } else {
                    bind(set);
                }
            }
        }
        loaded.holder_sets = Arc::new(binding);
        Ok(loaded)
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
    pub fn random_sequence(&self, table: &str) -> Option<&str> {
        self.tables.get(table)?["random_sequence"].as_str()
    }
    pub fn max_stack(&self, item: &str) -> i32 {
        self.facts(item).max_stack
    }
    pub fn max_damage(&self, item: &str) -> i32 {
        self.facts(item).max_damage
    }
    /// Whether a registry tag (`entity_type`, `damage_type`, `item`...) holds `id`.
    pub fn in_tag(&self, registry: &str, tag: &str, id: &str) -> bool {
        self.tag(registry, tag).iter().any(|m| m == id)
    }
    /// `EnchantmentHelper.getEnchantmentLevel(enchantment, entity)`: the best
    /// level on the items in the enchantment's slots.
    pub fn enchantment_level(&self, enchantment: &str, entity: &LootEntity) -> i32 {
        let Some(e) = self.enchantments.iter().find(|e| e.name == enchantment) else {
            return 0;
        };
        if !entity.living {
            return 0;
        }
        EQUIPMENT_SLOTS
            .iter()
            .filter(|slot| e.slots.iter().any(|g| slot_in_group(slot, g)))
            .filter_map(|slot| entity.item(slot))
            .map(|stack| item_level(stack, enchantment))
            .max()
            .unwrap_or(0)
    }
    /// Whether an item carries an enchantment with `prevent_equipment_drop`.
    pub fn prevents_equipment_drop(&self, stack: &LootStack) -> bool {
        stack.enchantments.iter().any(|(name, _)| {
            self.enchantments.iter().any(|e| {
                &e.name == name && !e.effects["minecraft:prevent_equipment_drop"].is_null()
            })
        })
    }
    /// `EnchantmentHelper.processEquipmentDropChance`: the victim's and the
    /// attacker's `equipment_drops` effects (Looting) applied to `chance`.
    pub fn equipment_drop_chance(&self, params: &EntityLootParams, chance: f32) -> f32 {
        // Enchantment.damageContext: no luck and no killing player.
        let damage_params = EntityFacts {
            player: None,
            ..params.into()
        };
        let mut c = Context {
            query: query::current_query(),
            place: current_native_loot_place(),
            data: self,
            local_bindings: None,
            random: LegacyRandom::new(0),
            biome: None,
            location: None,
            visited: Vec::new(),
            luck: 0.0,
            open_water: None,
            entity: Some(damage_params),
            enchanted_level: None,
        };
        let mut chance = chance;
        c.equipment_drops(&params.this, "victim", &mut chance);
        if let Some(attacker) = params
            .damage
            .as_ref()
            .and_then(|d| d.source.as_ref())
            .filter(|a| a.living)
        {
            c.equipment_drops(attacker, "attacker", &mut chance);
        }
        chance
    }
    /// Tag members in tag order (nested tags expanded in place, duplicates
    /// dropped).
    fn tag(&self, registry: &str, name: &str) -> Vec<String> {
        self.members(registry, name).unwrap_or_default()
    }
    /// A published HolderSet: "#tag", "id" or resolved IDs. Objects bind at load.
    fn holder_set(&self, registry: &str, v: &Value) -> Vec<String> {
        match v {
            Value::String(s) => match s.strip_prefix('#') {
                Some(tag) => self.tag(registry, tag),
                None => vec![s.clone()],
            },
            Value::Array(a) => a
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect(),
            _ => Vec::new(),
        }
    }
    fn item_in(&self, item: &str, set: &Value) -> bool {
        let matches = |holder: &str| match holder.strip_prefix('#') {
            Some(tag) => self.tag("item", tag).iter().any(|id| id == item),
            None => holder == item,
        };
        match set {
            Value::String(holder) => matches(holder),
            Value::Array(holders) => holders.iter().filter_map(Value::as_str).any(matches),
            _ => false,
        }
    }
    fn supports(&self, item: &str, enchantment: &Enchantment) -> bool {
        self.support_answers
            .answer(item, &enchantment.name)
            .unwrap_or_else(|| self.item_in(item, &enchantment.supported))
    }
    fn facts(&self, item: &str) -> ItemFacts {
        self.items.get(item).copied().unwrap_or(ItemFacts {
            max_stack: 64,
            ..ItemFacts::default()
        })
    }

    /// LootTable.getRandomItems for an entity context: the generated stacks
    /// after the stack splitter, in order. `random` is the table's random
    /// sequence (or the level random) and is advanced.
    pub fn roll_entity<R: RandomSource + Clone>(
        &self,
        table: &str,
        random: &mut R,
        params: &EntityLootParams,
    ) -> Vec<LootStack> {
        self.roll_entity_with(table, random, params, None)
    }
    /// [`Self::roll_entity`] for a death, with `level` asked each time
    /// `enchanted_count_increase` or `random_chance_with_enchanted_bonus`
    /// reads the attacker's level.
    pub fn roll_death_entity<R: RandomSource + Clone>(
        &self,
        table: &str,
        random: &mut R,
        params: &EntityLootParams,
        level: &mut EnchantedLevel<'_, R>,
    ) -> Vec<LootStack> {
        self.roll_entity_with(table, random, params, Some(level))
    }
    fn roll_entity_with<'a, R: RandomSource + Clone>(
        &'a self,
        table: &str,
        random: &mut R,
        params: &'a EntityLootParams,
        enchanted_level: Option<&'a mut EnchantedLevel<'a, R>>,
    ) -> Vec<LootStack> {
        let Some(json) = self.tables.get(table) else {
            return Vec::new();
        };
        let mut c = Context {
            query: query::current_query(),
            place: current_native_loot_place(),
            data: self,
            local_bindings: None,
            random: random.clone(),
            biome: None,
            location: None,
            visited: Vec::new(),
            luck: params.luck,
            open_water: None,
            entity: Some(params.into()),
            enchanted_level,
        };
        let items = c.roll_root(Some(table), json);
        *random = c.random;
        items
    }
    /// One loot condition tested with no table around it, as an advancement's `player`
    /// predicate does: `entity` is `this_entity`, `place` the level and origin. A parameter the
    /// caller lacks (a damage source, a tool, a block state) makes the conditions that read it
    /// fail, as a context without it does. `random` is advanced by the draws.
    pub fn condition_holds<R: RandomSource + Clone>(
        &self,
        condition: &Value,
        entity: Option<&LootEntity>,
        place: LootPlace,
        random: &mut R,
    ) -> bool {
        let facts = entity.map(|this| EntityFacts {
            this,
            damage: None,
            player: None,
            attacker: None,
        });
        let mut c = Context {
            query: query::current_query(),
            place: Some(Arc::new(place)),
            data: self,
            local_bindings: None,
            random: random.clone(),
            biome: None,
            location: None,
            visited: Vec::new(),
            luck: 0.0,
            open_water: None,
            entity: facts,
            enchanted_level: None,
        };
        let holds = c.condition(condition);
        *random = c.random;
        holds
    }
    /// LootTable.getRandomItems with an empty context (a trial spawner's
    /// reward): the stacks after the stack splitter. `random` is the table's
    /// random sequence (or the level random) and is advanced.
    pub fn roll_split<R: RandomSource + Clone>(
        &self,
        table: &str,
        random: &mut R,
    ) -> Vec<LootStack> {
        self.roll_container_with(table, random, ContainerLootContext::default())
            .unwrap_or_default()
    }
    /// LootTable.createStackSplitter (every item is enabled).
    fn split(&self, stack: LootStack, items: &mut Vec<LootStack>) {
        let max = self.facts(&stack.item).max_stack.max(1);
        if stack.count < max {
            items.push(stack);
        } else {
            let mut count = stack.count;
            while count > 0 {
                let mut copy = stack.clone();
                copy.count = max.min(count);
                count -= copy.count;
                items.push(copy);
            }
        }
    }
}

/// `MobEffect.isInstantaneous`.
fn is_instantaneous(effect: &str) -> bool {
    matches!(
        effect,
        "minecraft:saturation" | "minecraft:instant_health" | "minecraft:instant_damage"
    )
}
/// The level of one enchantment on a stack (its `enchantments` component).
fn item_level(stack: &LootStack, enchantment: &str) -> i32 {
    stack
        .enchantments
        .iter()
        .find(|(n, _)| n == enchantment)
        .map_or(0, |(_, l)| *l)
}
/// Util.shuffle.
fn shuffle<T>(list: &mut [T], random: &mut impl RandomSource) {
    for i in (2..=list.len()).rev() {
        let j = random.next_int_bound(i as i32).unwrap_or(0) as usize;
        list.swap(i - 1, j);
    }
}
/// EnchantmentHelper's weighted selection over the eligible registry entries.
fn weighted_enchantment(
    data: &LootData,
    random: &mut impl RandomSource,
    list: &[(usize, i32)],
) -> Option<(usize, i32)> {
    let total: i64 = list
        .iter()
        .map(|&(i, _)| i64::from(data.enchantments[i].weight))
        .sum();
    if total <= 0 {
        return None;
    }
    let mut selection = weight_draw(random, total);
    for &entry in list {
        selection -= i64::from(data.enchantments[entry.0].weight);
        if selection < 0 {
            return Some(entry);
        }
    }
    None
}

// Preserve vanilla's int draw. Oversized pack totals use one unsigned long
// modulo the total, a bounded, slightly biased fallback.
fn weight_draw(random: &mut impl RandomSource, total: i64) -> i64 {
    if total <= i64::from(i32::MAX) {
        i64::from(random.next_int_bound(total as i32).unwrap_or(0))
    } else {
        ((random.next_long() as u64) % total as u64) as i64
    }
}

/// Mth.nextInt.
fn next_int(random: &mut impl RandomSource, min: i32, max: i32) -> i32 {
    if min >= max {
        min
    } else {
        random.next_int_bound(max - min + 1).unwrap_or(0) + min
    }
}
/// LootTable.shuffleAndSplitItems.
fn shuffle_and_split(result: &mut Vec<LootStack>, slots: usize, random: &mut impl RandomSource) {
    let mut splittable = Vec::new();
    result.retain(|s| {
        if s.is_empty() {
            false
        } else if s.count > 1 {
            splittable.push(s.clone());
            false
        } else {
            true
        }
    });
    while slots as i64 - result.len() as i64 - splittable.len() as i64 > 0 && !splittable.is_empty()
    {
        let index = next_int(random, 0, splittable.len() as i32 - 1) as usize;
        let mut stack = splittable.remove(index);
        let remove = next_int(random, 1, stack.count / 2).min(stack.count);
        let mut copy = stack.clone();
        copy.count = remove;
        stack.count -= remove;
        if stack.count > 1 && random.next_boolean() {
            splittable.push(stack);
        } else {
            result.push(stack);
        }
        if copy.count > 1 && random.next_boolean() {
            splittable.push(copy);
        } else {
            result.push(copy);
        }
    }
    result.append(&mut splittable);
    shuffle(result, random);
}

struct Context<'a, R> {
    query: std::rc::Rc<query::LootQuery>,
    place: Option<Arc<LootPlace>>,
    data: &'a LootData,
    local_bindings: Option<&'a types::RuleMap>,
    random: R,
    biome: Option<&'a str>,
    /// `ORIGIN` and the level, for `location_check`; None without an origin.
    location: Option<LootLocation<'a>>,
    visited: Vec<String>,
    /// LootContext.getLuck.
    luck: f32,
    /// A fishing hook's `is_open_water` for `entity_properties` (None: no entity).
    open_water: Option<bool>,
    /// The entity, damage source and killer parameters.
    entity: Option<EntityFacts<'a>>,
    /// Asked for a death's enchantment levels; None for every other roll.
    enchanted_level: Option<&'a mut EnchantedLevel<'a, R>>,
}
/// A range predicate written as `{min?, max?}`, not as a single provider.
/// `TimeCheck.test`'s ticks: the named clock's total in `place`'s level, modulo the condition's
/// period. `None` when the level has no such clock or the period is zero: the check never holds.
pub fn time_check_ticks(place: Option<&LootPlace>, condition: &Value) -> Option<i64> {
    let total = place?
        .level
        .as_ref()?
        .clocks
        .get(condition["clock"].as_str()?)
        .copied()?;
    match condition["period"].as_i64() {
        Some(0) => None,
        Some(period) => Some(total.wrapping_rem(period)),
        None => Some(total),
    }
}

fn is_line(range: &Value) -> bool {
    range.as_object().is_some_and(|o| !o.contains_key("type"))
}
/// A line with neither bound.
fn is_open_range(range: &Value) -> bool {
    is_line(range) && range["min"].is_null() && range["max"].is_null()
}
type Sink<'s, R> = dyn FnMut(&mut Context<'_, R>, LootStack) + 's;

#[derive(Clone, Copy)]
struct EntityFacts<'a> {
    this: &'a LootEntity,
    damage: Option<&'a LootDamage>,
    player: Option<&'a LootEntity>,
    attacker: Option<&'a LootEntity>,
}

impl<'a> From<&'a EntityLootParams> for EntityFacts<'a> {
    fn from(params: &'a EntityLootParams) -> Self {
        Self {
            this: &params.this,
            damage: params.damage.as_ref(),
            player: params.player.as_ref(),
            attacker: params.attacker.as_ref(),
        }
    }
}

impl<R: RandomSource> Context<'_, R> {
    /// A `LootContext.EntityTarget` parameter.
    fn target(&self, name: &str) -> Option<&LootEntity> {
        let p = self.entity?;
        match name {
            "this" => Some(p.this),
            "attacker" => p.damage.and_then(|d| d.source.as_ref()).or(p.attacker),
            "direct_attacker" => p.damage?.direct.as_ref(),
            "attacking_player" => p.player,
            _ => None,
        }
    }
    /// The `ATTACKING_ENTITY` parameter when it is a living entity.
    fn living_attacker(&self) -> Option<&LootEntity> {
        self.target("attacker").filter(|a| a.living)
    }
    /// The level `EnchantedCountIncreaseFunction` and
    /// `LootItemRandomChanceWithEnchantedBonusCondition` use: the living
    /// attacker's (0 without one), then what the death's `enchanted_level`
    /// makes of it, up to what a table reads.
    fn attacker_level(&mut self, enchantment: &str) -> i32 {
        let data = self.data;
        let level = self
            .living_attacker()
            .map_or(0, |a| data.enchantment_level(enchantment, a));
        let level = match &mut self.enchanted_level {
            Some(ask) => ask(&mut self.random, enchantment, level),
            None => level,
        };
        level.min(MAX_LOOT_LEVEL)
    }
    /// The `equipment_drops` effects on one entity's equipment
    /// (`runIterationOnEquipment`), for the given `enchanted` target.
    fn equipment_drops(&mut self, holder: &LootEntity, enchanted: &str, chance: &mut f32) {
        let data = self.data;
        for slot in EQUIPMENT_SLOTS {
            let Some(stack) = holder.item(slot) else {
                continue;
            };
            for (name, level) in &stack.enchantments {
                let Some(e) = data.enchantments.iter().find(|e| &e.name == name) else {
                    continue;
                };
                if !e.slots.iter().any(|g| slot_in_group(slot, g)) {
                    continue;
                }
                for effect in e.effects["minecraft:equipment_drops"]
                    .as_array()
                    .into_iter()
                    .flatten()
                {
                    if effect["enchanted"].as_str() != Some(enchanted)
                        || effect["affected"].as_str().unwrap_or("victim") != "victim"
                    {
                        continue;
                    }
                    if !effect["requirements"].is_null() && !self.condition(&effect["requirements"])
                    {
                        continue;
                    }
                    let value = level_value(&effect["effect"]["value"], *level);
                    *chance = match effect["effect"]["type"].as_str().unwrap_or("") {
                        "minecraft:add" => *chance + value,
                        "minecraft:multiply" => *chance * value,
                        "minecraft:set" => value,
                        _ => *chance,
                    };
                }
            }
        }
    }
    /// EntityPredicate.matches (false without an entity).
    fn entity_matches(&self, p: &Value, e: Option<&LootEntity>) -> bool {
        self.data.entity_matches(p, e)
    }
    /// A number provider. An unknown type gives 0, as in items.rs `number`
    /// (a data pack's typo yields nothing rather than a full roll).
    fn int(&mut self, v: &Value) -> i32 {
        match v {
            Value::Number(_) => int_value(v).unwrap_or(0) as i32,
            Value::Object(_) => match v["type"].as_str().unwrap_or("") {
                "minecraft:constant" => self.int(&v["value"]),
                "minecraft:uniform" => {
                    let min = self.int(&v["min"]);
                    let max = self.int(&v["max"]);
                    next_int(&mut self.random, min, max)
                }
                "minecraft:binomial" => {
                    let n = self.int(&v["n"]);
                    let p = self.float(&v["p"]);
                    (0..n).filter(|_| self.random.next_float() < p).count() as i32
                }
                _ => 0,
            },
            _ => 0,
        }
    }
    fn float(&mut self, v: &Value) -> f32 {
        match v {
            Value::Number(n) => n.as_f64().unwrap_or(0.) as f32,
            Value::Object(_) => match v["type"].as_str().unwrap_or("") {
                "minecraft:constant" => self.float(&v["value"]),
                "minecraft:uniform" => {
                    let min = self.float(&v["min"]);
                    let max = self.float(&v["max"]);
                    if min >= max {
                        min
                    } else {
                        self.random.next_float() * (max - min) + min
                    }
                }
                _ => 0.,
            },
            _ => 0.,
        }
    }
    /// `IntRangePredicate.test`: a bare provider is a point, an object with no `type` a line
    /// whose bounds are providers read lowest first.
    fn int_in_range(&mut self, range: &Value, input: i32) -> bool {
        if is_line(range) {
            (range["min"].is_null() || input >= self.int(&range["min"]))
                && (range["max"].is_null() || input <= self.int(&range["max"]))
        } else {
            input == self.int(range)
        }
    }
    /// `FloatRangePredicate.test`, as `int_in_range`.
    fn float_in_range(&mut self, range: &Value, input: f32) -> bool {
        if is_line(range) {
            (range["min"].is_null() || input >= self.float(&range["min"]))
                && (range["max"].is_null() || input <= self.float(&range["max"]))
        } else {
            input == self.float(range)
        }
    }
    fn condition(&mut self, c: &Value) -> bool {
        self.condition_with_bindings(c, self.local_bindings)
    }
    fn condition_with_bindings(&mut self, c: &Value, bindings: Option<&types::RuleMap>) -> bool {
        if let Some(holds) = query::condition(
            c,
            &self.query,
            self.query
                .tool
                .as_ref()
                .map(|tool| tool as &dyn query::LootAbilityTool),
            self.data,
            |item, ability| {
                crate::native_load_hooks::item_ability_default(item, ability, self.data)
            },
        ) {
            return holds;
        }
        let data = self.data;
        match c {
            Value::Null => true,
            Value::Array(list) => list
                .iter()
                .all(|c| self.condition_with_bindings(c, bindings)),
            Value::String(id) => match data.predicates.get(id) {
                Some(p) => self.condition_with_bindings(p, None),
                None => false,
            },
            Value::Object(_) => match c["type"].as_str().unwrap_or("") {
                "minecraft:inverted" => !self.condition_with_bindings(&c["term"], bindings),
                "minecraft:all_of" => c["terms"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .all(|t| self.condition_with_bindings(t, bindings)),
                "minecraft:any_of" => c["terms"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .any(|t| self.condition_with_bindings(t, bindings)),
                // FishingHookPredicate: the only entity property a hook has.
                "minecraft:entity_properties"
                    if self.open_water.is_some()
                        && c["predicate"].as_object().is_some_and(|o| {
                            o.len() == 1
                                && o.get("minecraft:type_specific/fishing_hook")
                                    .is_some_and(Value::is_object)
                        }) =>
                {
                    c["predicate"]["minecraft:type_specific/fishing_hook"]["in_open_water"]
                        .as_bool()
                        .is_none_or(|want| Some(want) == self.open_water)
                }
                "minecraft:entity_properties" if self.entity.is_some() => {
                    let target = self.target(c["entity"].as_str().unwrap_or("this"));
                    c["predicate"].is_null() || self.entity_matches(&c["predicate"], target)
                }
                "minecraft:entity_properties" => false,
                "minecraft:killed_by_player" => self.entity.is_some_and(|p| p.player.is_some()),
                "minecraft:random_chance_with_enchanted_bonus" => {
                    let level = self.attacker_level(c["enchantment"].as_str().unwrap_or(""));
                    let chance = if level > 0 {
                        level_value(&c["enchanted_chance"], level)
                    } else {
                        c["unenchanted_chance"].as_f64().unwrap_or(0.) as f32
                    };
                    self.random.next_float() < chance
                }
                // DamageSourcePredicate (false without a damage source).
                "minecraft:damage_source_properties" => {
                    let Some(damage) = self.entity.and_then(|p| p.damage) else {
                        return false;
                    };
                    let p = &c["predicate"];
                    let tags_ok = p["tags"].as_array().into_iter().flatten().all(|t| {
                        let id = t["id"].as_str().unwrap_or("");
                        let has = match id.strip_prefix('#') {
                            Some(tag) => data.in_tag("damage_type", tag, &damage.kind),
                            None => id == damage.kind,
                        };
                        has == t["expected"].as_bool().unwrap_or(false)
                    });
                    tags_ok
                        && (p["direct_entity"].is_null()
                            || self.entity_matches(&p["direct_entity"], damage.direct.as_ref()))
                        && (p["source_entity"].is_null()
                            || self.entity_matches(&p["source_entity"], damage.source.as_ref()))
                        && p["is_direct"]
                            .as_bool()
                            .is_none_or(|want| damage.is_direct == want)
                }
                // WeatherCheck: the level's rain and thunder (false without a level).
                "minecraft:weather_check" => {
                    let Some(level) = self.place.as_deref().and_then(|p| p.level.as_ref()) else {
                        return false;
                    };
                    let (raining, thundering) = (level.raining, level.thundering);
                    c["raining"].as_bool().is_none_or(|want| want == raining)
                        && c["thundering"]
                            .as_bool()
                            .is_none_or(|want| want == thundering)
                }
                // TimeCheck: the clock's total ticks, modulo the period, in the range. A clock
                // the level does not have never matches.
                "minecraft:time_check" => {
                    let Some(time) = time_check_ticks(self.place.as_deref(), c) else {
                        return false;
                    };
                    self.int_in_range(&c["value"], time as i32)
                }
                "minecraft:int_value_check" => {
                    let range = &c["test"];
                    // A range with no bound holds without reading the value, as `Line.test` does.
                    if is_open_range(range) {
                        return true;
                    }
                    let input = self.int(&c["value"]);
                    self.int_in_range(range, input)
                }
                "minecraft:float_value_check" => {
                    let range = &c["test"];
                    if is_open_range(range) {
                        return true;
                    }
                    let input = self.float(&c["value"]);
                    self.float_in_range(range, input)
                }
                "minecraft:random_chance" => {
                    let chance = self.float(&c["chance"]);
                    self.random.next_float() < chance
                }
                // `LocationCheck.test`: false without an origin.
                "minecraft:location_check" => self.location.is_some_and(|at| at.check(c)),
                // A validated registered condition runs in the current roll's order.
                k if k.contains(':') && !k.starts_with("minecraft:") => {
                    self.registered_condition(bindings, k, c)
                }
                // An unknown type fails, as in items.rs `condition`.
                _ => false,
            },
            _ => false,
        }
    }
    /// An item modifier (typed object, inline list or registry reference).
    fn modify(&mut self, m: &Value, stack: LootStack) -> LootStack {
        let data = self.data;
        match m {
            Value::Null => stack,
            Value::Array(list) => list.iter().fold(stack, |s, f| self.modify(f, s)),
            Value::String(id) => match data.modifiers.get(id) {
                Some(f) => self.modify(f, stack),
                None => stack,
            },
            Value::Object(_) => {
                if self
                    .data
                    .bindings
                    .conditional(m["type"].as_str().unwrap_or(""))
                    && !m["condition"].is_null()
                    && !self.condition(&m["condition"])
                {
                    return stack;
                }
                self.run(m, stack)
            }
            _ => stack,
        }
    }
    fn run(&mut self, f: &Value, mut stack: LootStack) -> LootStack {
        let data = self.data;
        match f["type"].as_str().unwrap_or("") {
            "minecraft:sequence" => {
                for function in f["functions"].as_array().into_iter().flatten() {
                    stack = self.modify(function, stack);
                }
            }
            "minecraft:set_count" => {
                let base = if f["add"].as_bool() == Some(true) {
                    stack.get_count()
                } else {
                    0
                };
                stack.count = base + self.int(&f["count"]);
            }
            "minecraft:limit_count" => {
                let limit = &f["limit"];
                let mut count = stack.get_count();
                if let Some(min) = int_value(&limit["min"]) {
                    count = count.max(min as i32);
                }
                if let Some(max) = int_value(&limit["max"]) {
                    count = count.min(max as i32);
                }
                stack.count = count;
            }
            "minecraft:set_damage" => {
                let max = data.facts(&stack.item).max_damage;
                if max > 0 {
                    let base = if f["add"].as_bool() == Some(true) {
                        1. - stack.damage as f32 / max as f32
                    } else {
                        0.
                    };
                    let pct = 1. - (self.float(&f["damage"]) + base).clamp(0., 1.);
                    stack.damage = (pct * max as f32).floor() as i32;
                }
            }
            "minecraft:enchant_randomly" => {
                let book = stack.item == "minecraft:book";
                let check = !book && f["only_compatible"].as_bool().unwrap_or(true);
                let options: Vec<usize> = match f.get("options") {
                    Some(o) => data
                        .holder_set("enchantment", o)
                        .iter()
                        .filter_map(|n| data.enchantments.iter().position(|e| &e.name == n))
                        .collect(),
                    None => (0..data.enchantments.len()).collect(),
                };
                let options: Vec<usize> = options
                    .into_iter()
                    .filter(|&i| !check || data.supports(&stack.item, &data.enchantments[i]))
                    .collect();
                if !options.is_empty() {
                    let pick = self
                        .random
                        .next_int_bound(options.len() as i32)
                        .unwrap_or(0) as usize;
                    let e = &data.enchantments[options[pick]];
                    let level = next_int(&mut self.random, 1, e.max_level);
                    if book {
                        stack.item = "minecraft:enchanted_book".into();
                    }
                    enchant(&mut stack, &e.name, level);
                }
            }
            "minecraft:enchant_with_levels" => {
                let cost = self.int(&f["levels"]);
                let source: Vec<usize> = match f.get("options") {
                    Some(o) => data
                        .holder_set("enchantment", o)
                        .iter()
                        .filter_map(|n| data.enchantments.iter().position(|e| &e.name == n))
                        .collect(),
                    None => (0..data.enchantments.len()).collect(),
                };
                let chosen = self.select_enchantments(&stack.item, cost, &source);
                if stack.item == "minecraft:book" {
                    stack.item = "minecraft:enchanted_book".into();
                }
                for (i, level) in chosen {
                    enchant(&mut stack, &data.enchantments[i].name, level);
                }
            }
            "minecraft:set_enchantments" => {
                if let Some(map) = f["enchantments"].as_object() {
                    set_enchantments(&mut stack, map, |value| self.int(value));
                }
            }
            "minecraft:set_potion" => stack.potion = f["id"].as_str().map(str::to_owned),
            "minecraft:set_stew_effect" => {
                let effects = f["effects"].as_array().cloned().unwrap_or_default();
                if stack.item == "minecraft:suspicious_stew" && !effects.is_empty() {
                    let pick = self
                        .random
                        .next_int_bound(effects.len() as i32)
                        .unwrap_or(0) as usize;
                    let effect = effects[pick]["type"].as_str().unwrap_or("");
                    let mut duration = self.int(&effects[pick]["duration"]);
                    // Seconds, unless the effect is instantaneous.
                    if !is_instantaneous(effect) {
                        duration *= 20;
                    }
                    // SuspiciousStewEffects.withEffectAdded
                    stack.stew_effects.push((effect.to_owned(), duration));
                }
            }
            "minecraft:set_ominous_bottle_amplifier" => {
                stack.ominous_amplifier = Some(self.int(&f["amplifier"]));
            }
            // SetInstrumentFunction: `options.getRandomElement(random)` becomes the item's
            // `instrument` component (a goat horn's tune).
            "minecraft:set_instrument" => {
                let options = data.holder_set("instrument", &f["options"]);
                if !options.is_empty() {
                    let pick = self
                        .random
                        .next_int_bound(options.len() as i32)
                        .unwrap_or(0) as usize;
                    stack.components.push((
                        "minecraft:instrument".to_owned(),
                        Some(Tag::String(options[pick].as_str().into())),
                    ));
                }
            }
            // ToggleTooltips: each named component keeps or loses its tooltip
            // line; the `minecraft:tooltip_display` component carries the
            // hidden ids (and a `hide_tooltip` an earlier function set). The
            // item layer reads the component for its tooltip
            // (`item_tooltip::TooltipDisplay`), so the ids are kept as given.
            "minecraft:toggle_tooltips" => {
                let id = "minecraft:tooltip_display";
                let mut display = stack
                    .components
                    .iter()
                    .rev()
                    .find(|(k, _)| k == id)
                    .and_then(|(_, v)| match v {
                        Some(Tag::Compound(map)) => Some(map.clone()),
                        _ => None,
                    })
                    .unwrap_or_default();
                let mut hidden = match display.remove(&"hidden_components".into()) {
                    Some(Tag::List(values)) => values,
                    _ => Vec::new(),
                };
                for (component, shown) in f["toggles"].as_object().into_iter().flatten() {
                    hidden.retain(
                        |h| !matches!(h, Tag::String(value) if value == &component.as_str().into()),
                    );
                    if shown.as_bool() == Some(false) {
                        hidden.push(Tag::String(component.as_str().into()));
                    }
                }
                if !hidden.is_empty() {
                    display.insert("hidden_components".into(), Tag::List(hidden));
                }
                stack.components.retain(|(k, _)| k != id);
                if !display.is_empty() {
                    stack
                        .components
                        .push((id.to_owned(), Some(Tag::Compound(display))));
                }
            }
            "minecraft:set_item" => {
                if let Some(item) = f["item"].as_str() {
                    stack.item = item.to_owned();
                }
            }
            // ExplorationMapFunction needs an origin; with one, the map is
            // taken as found here and the game runs the structure search
            // (it drops the map when nothing is found, as the filtered
            // map_id check after it would).
            "minecraft:exploration_map" => {
                stack.map = self.location.is_some();
                if stack.map {
                    stack.exploration = Some(Box::new(ExplorationMap::from_json(f)));
                }
            }
            "minecraft:copy_components" => self.copy_source_components(f, &mut stack),
            "minecraft:copy_custom_data" => self.copy_source_custom_data(f, &mut stack),
            "minecraft:filtered" => {
                let pass = self.item_matches(&f["item_filter"], &stack);
                let branch = if pass { &f["on_pass"] } else { &f["on_fail"] };
                stack = self.modify(branch, stack);
            }
            "minecraft:discard" => stack.count = 0,
            // SetCustomDataFunction: the function's compound merges into the
            // `minecraft:custom_data` component the stack already has, a
            // nested compound key by key and any other value replaced. The
            // item layer keeps the component in `other`, where the spawn egg,
            // bucket and block entity code read it.
            "minecraft:set_custom_data" => {
                let id = "minecraft:custom_data";
                // `TagParser.LENIENT_CODEC`: the tag, and the component, may
                // be a compound or its SNBT text ("tag": "{a:1b}").
                let Some(encoded) = json_tag(&f["tag"]) else {
                    return stack;
                };
                let Ok(tag) = crate::custom_data::borrow(&encoded) else {
                    return stack;
                };
                let Ok(original) = self.effective_custom_data(&stack) else {
                    return stack;
                };
                let mut data = original
                    .map(std::borrow::Cow::into_owned)
                    .unwrap_or_default();
                crate::nbt_path::merge_compound(&mut data, &tag);
                stack
                    .components
                    .retain(|(key, _)| key != id && key != "!minecraft:custom_data");
                stack.components.push((
                    id.to_owned(),
                    (!data.is_empty()).then_some(Tag::Compound(data)),
                ));
            }
            "minecraft:enchanted_count_increase" => {
                let level = self.attacker_level(f["enchantment"].as_str().unwrap_or(""));
                if level != 0 {
                    let addition = level as f32 * self.float(&f["count"]);
                    // ItemStack.grow(Math.round(addition)): an int sum, so a mod's
                    // huge level wraps as in Java, and the stack is empty.
                    stack.count = stack
                        .get_count()
                        .wrapping_add((addition + 0.5).floor() as i32);
                    let limit = int_value(&f["limit"]).unwrap_or(0) as i32;
                    if limit > 0 && !stack.is_empty() && stack.count > limit {
                        stack.count = limit;
                    }
                }
            }
            "minecraft:furnace_smelt" => {
                if !stack.is_empty()
                    && let Some((_, result, count)) = data
                        .smelting
                        .iter()
                        .find(|(ingredient, _, _)| data.item_in(&stack.item, ingredient))
                {
                    let input = if f["use_input_count"].as_bool().unwrap_or(true) {
                        stack.count
                    } else {
                        1
                    };
                    let mut smelted = LootStack::new(result);
                    smelted.count = (input * count).min(data.facts(result).max_stack);
                    stack = smelted;
                }
            }
            // SetLoreFunction: the lines, each a text component, go through
            // the function's `ListOperation` over the `minecraft:lore`
            // component the stack already has. The item layer reads that
            // component back for the tooltip (`item_tooltip::lore_texts`), so
            // the lines are kept as written; the `resolutionContext` selectors
            // are not modelled.
            "minecraft:set_lore" => {
                let id = "minecraft:lore";
                let old = stack
                    .components
                    .iter()
                    .find(|(k, _)| k == id)
                    .and_then(|(_, v)| match v {
                        Some(Tag::List(values)) => Some(values.clone()),
                        _ => None,
                    })
                    .unwrap_or_default();
                let mut spec = f.clone();
                spec["values"] = f["lore"].clone();
                let lines = list_operation(&spec, old, |v| {
                    sunrise_core::json_nbt::json_to_tag(v).unwrap_or(Tag::String("".into()))
                });
                stack.components.retain(|(k, _)| k != id);
                stack
                    .components
                    .push((id.to_owned(), Some(Tag::List(lines))));
            }
            // SetNameFunction: the component the target names (custom_name by
            // default). The entity-resolved selectors and scores are not
            // modelled; no table uses `entity`.
            "minecraft:set_name" if !f["name"].is_null() => {
                let target = f["target"].as_str().unwrap_or("custom_name");
                let id = format!("minecraft:{target}");
                stack.names.retain(|(k, _)| *k != id);
                stack.names.push((id, f["name"].clone()));
            }
            // SetCustomModelDataFunction: the model data's four lists, each
            // by a `ListOperation` over the component the stack already has.
            // Floats and colours come from number providers (drawn with the
            // loot random), flags and strings as they are written.
            "minecraft:set_custom_model_data" => {
                let id = "minecraft:custom_model_data";
                let content = stack.components.iter().rev().find(|(k, _)| k == id);
                let mut content = content
                    .and_then(|(_, v)| match v {
                        Some(Tag::Compound(map)) => Some(map.clone()),
                        _ => None,
                    })
                    .unwrap_or_default();
                let old = |key: &str| -> Vec<Tag> {
                    match content.get(&key.into()) {
                        Some(Tag::List(values)) => values
                            .iter()
                            .map(|value| {
                                let number = match value {
                                    Tag::Byte(v) => Some(f64::from(*v)),
                                    Tag::Short(v) => Some(f64::from(*v)),
                                    Tag::Int(v) => Some(f64::from(*v)),
                                    Tag::Long(v) => Some(*v as f64),
                                    Tag::Float(v) => Some(f64::from(f32::from_bits(*v))),
                                    Tag::Double(v) => Some(f64::from_bits(*v)),
                                    _ => None,
                                };
                                match (key, number) {
                                    ("floats", Some(v)) => Tag::Float((v as f32).to_bits()),
                                    ("colors", Some(v)) => Tag::Int(v as i32),
                                    _ => value.clone(),
                                }
                            })
                            .collect(),
                        _ => Vec::new(),
                    }
                };
                let mut replaced: Vec<(&str, Vec<Tag>)> = Vec::new();
                if f["floats"].is_object() {
                    let list = list_operation(&f["floats"], old("floats"), |v| {
                        Tag::Float(self.float(v).to_bits())
                    });
                    replaced.push(("floats", list));
                }
                if f["flags"].is_object() {
                    let list = list_operation(&f["flags"], old("flags"), |v| {
                        Tag::Byte(i8::from(v.as_bool().unwrap_or(false)))
                    });
                    replaced.push(("flags", list));
                }
                if f["strings"].is_object() {
                    let list = list_operation(&f["strings"], old("strings"), |v| {
                        Tag::String(v.as_str().unwrap_or_default().into())
                    });
                    replaced.push(("strings", list));
                }
                if f["colors"].is_object() {
                    let list =
                        list_operation(&f["colors"], old("colors"), |v| Tag::Int(self.int(v)));
                    replaced.push(("colors", list));
                }
                for (key, list) in replaced {
                    content.insert(key.into(), Tag::List(list));
                }
                stack.components.retain(|(k, _)| k != id);
                stack
                    .components
                    .push((id.to_owned(), Some(Tag::Compound(content))));
            }
            // SetBannerPatternFunction: the layers a banner or shield gets,
            // replacing the component's own list or added to its end
            // (`BannerPatternLayers.Builder.addAll` twice). A layer is a
            // pattern id and a dye name, so the list is kept as it came.
            "minecraft:set_banner_pattern" => {
                let id = "minecraft:banner_patterns";
                let Ok(Tag::List(layers)) = sunrise_core::json_nbt::json_to_tag(&f["patterns"])
                else {
                    return stack;
                };
                let layers = if f["append"].as_bool() == Some(true) {
                    stack
                        .components
                        .iter()
                        .rev()
                        .find(|(k, _)| k == id)
                        .and_then(|(_, v)| match v {
                            Some(Tag::List(values)) => Some(values.clone()),
                            _ => None,
                        })
                        .unwrap_or_default()
                        .into_iter()
                        .chain(layers)
                        .collect()
                } else {
                    layers
                };
                stack.components.retain(|(k, _)| k != id);
                stack
                    .components
                    .push((id.to_owned(), Some(Tag::List(layers))));
            }
            // SetBookCoverFunction: the written book's title, author and
            // generation, kept over the component the stack already carries (an
            // earlier function's) with its pages and resolved flag. The title is
            // a `Filterable` (raw text, filtered when a server filtered it), so
            // it is kept as it came; a non-book item takes the component too, as
            // any component may sit on any stack.
            "minecraft:set_book_cover" => {
                let id = "minecraft:written_book_content";
                let mut content = stack
                    .components
                    .iter()
                    .rev()
                    .find(|(k, _)| k == id)
                    .and_then(|(_, v)| match v {
                        Some(Tag::Compound(map)) => Some(map.clone()),
                        _ => None,
                    })
                    .unwrap_or_default();
                {
                    let map = &mut content;
                    for field in ["title", "author"] {
                        if let Some(value) = f.get(field)
                            && let Ok(tag) = sunrise_core::json_nbt::json_to_tag(value)
                        {
                            map.insert(field.into(), tag);
                        }
                    }
                    // `WrittenBookContent`'s generation is 0 to 3; the codec
                    // refuses the rest, so a table that asks for more is clamped
                    // as the item's own parse does.
                    if let Some(generation) = int_value(&f["generation"]) {
                        map.insert("generation".into(), Tag::Int(generation.clamp(0, 3) as i32));
                    }
                }
                stack.components.retain(|(k, _)| k != id);
                stack
                    .components
                    .push((id.to_owned(), Some(Tag::Compound(content))));
            }
            // SetWrittenBookPagesFunction: the pages go through the function's
            // `ListOperation` over the written book content the stack already
            // has, keeping its title, author and generation. The item layer
            // reads the content into the book's fields
            // (`item_data::written_book_from_tag`).
            "minecraft:set_written_book_pages" => {
                let id = "minecraft:written_book_content";
                let mut content = stack
                    .components
                    .iter()
                    .rev()
                    .find(|(k, _)| k == id)
                    .and_then(|(_, v)| match v {
                        Some(Tag::Compound(map)) => Some(map.clone()),
                        _ => None,
                    })
                    .unwrap_or_default();
                let old = match content.remove(&"pages".into()) {
                    Some(Tag::List(values)) => values,
                    _ => Vec::new(),
                };
                let mut spec = f.clone();
                spec["values"] = f["pages"].clone();
                let pages = list_operation(&spec, old, |v| {
                    sunrise_core::json_nbt::json_to_tag(v).unwrap_or(Tag::String("".into()))
                });
                content.insert("pages".into(), Tag::List(pages));
                stack.components.retain(|(k, _)| k != id);
                stack
                    .components
                    .push((id.to_owned(), Some(Tag::Compound(content))));
            }
            // SetComponentsFunction: the patch's components, applied when the
            // stack becomes an item (trim on worn armour, see `mobs::finalize`).
            "minecraft:set_components" => {
                for (key, value) in f["components"].as_object().into_iter().flatten() {
                    // DataComponentPatch parses the identifier after peeling off `!`.
                    let (prefix, name) = key
                        .strip_prefix('!')
                        .map_or(("", key.as_str()), |name| ("!", name));
                    let Ok(id) = Identifier::parse(name) else {
                        continue;
                    };
                    let id = format!("{prefix}{id}");
                    let tag = if prefix == "!" {
                        Some(Tag::Compound(Default::default()))
                    } else if value.is_null() {
                        None
                    } else {
                        // CustomData uses TagParser's lenient codec: an SNBT
                        // string is a compound, not a literal string tag.
                        let decoded = if id == "minecraft:custom_data" && value.is_string() {
                            nbt_predicate_tag(value)
                        } else {
                            sunrise_core::json_nbt::json_to_tag(value).ok()
                        };
                        let Some(tag) = decoded else {
                            continue;
                        };
                        Some(tag)
                    };
                    stack.components.push((id, tag));
                }
            }
            // A validated registered function transforms only this stack.
            k if k.contains(':') && !k.starts_with("minecraft:") => {
                self.registered_function(k, f, &mut stack);
            }
            // Lore and other data without random draws.
            _ => {}
        }
        stack
    }
    /// ItemPredicate subset used by filtered modifiers and equipment.
    fn item_matches(&self, p: &Value, stack: &LootStack) -> bool {
        self.data.item_matches(p, stack)
    }
    /// EnchantmentHelper.selectEnchantment.
    fn select_enchantments(
        &mut self,
        item: &str,
        mut cost: i32,
        source: &[usize],
    ) -> Vec<(usize, i32)> {
        let data = self.data;
        let mut results = Vec::new();
        let Some(value) = data.facts(item).enchantable else {
            return results;
        };
        cost += 1
            + self.random.next_int_bound(value / 4 + 1).unwrap_or(0)
            + self.random.next_int_bound(value / 4 + 1).unwrap_or(0);
        let span = (self.random.next_float() + self.random.next_float() - 1.) * 0.15;
        cost = ((cost as f32 + cost as f32 * span + 0.5).floor() as i32).max(1);
        let book = item == "minecraft:book";
        let mut available: Vec<(usize, i32)> = Vec::new();
        for &i in source {
            let e = &data.enchantments[i];
            let primary = data
                .primary_answers
                .answer(item, &e.name)
                .unwrap_or_else(|| {
                    book || (data.supports(item, e)
                        && e.primary.as_ref().is_none_or(|p| data.item_in(item, p)))
                });
            if !primary {
                continue;
            }
            for level in (1..=e.max_level).rev() {
                if cost >= e.min_cost(level) && cost <= e.max_cost(level) {
                    available.push((i, level));
                    break;
                }
            }
        }
        if available.is_empty() {
            return results;
        }
        let pick = |random: &mut R, list: &[(usize, i32)]| weighted_enchantment(data, random, list);
        results.extend(pick(&mut self.random, &available));
        while self.random.next_int_bound(50).unwrap_or(0) <= cost {
            if let Some(&(last, _)) = results.last() {
                available.retain(|&(i, _)| self.compatible(last, i));
            }
            if available.is_empty() {
                break;
            }
            results.extend(pick(&mut self.random, &available));
            cost /= 2;
        }
        results
    }
    /// Enchantment.areCompatible.
    fn compatible(&self, a: usize, b: usize) -> bool {
        let data = self.data;
        let (ea, eb) = (&data.enchantments[a], &data.enchantments[b]);
        a != b
            && !data
                .holder_set("enchantment", &ea.exclusive)
                .contains(&eb.name)
            && !data
                .holder_set("enchantment", &eb.exclusive)
                .contains(&ea.name)
    }
    /// LootTable.getRandomItemsRaw.
    fn table_raw(&mut self, name: &str, table: &Value, sink: &mut Sink<'_, R>) {
        if self.visited.iter().any(|v| v == name) {
            return;
        }
        self.visited.push(name.to_owned());
        let table_modifier = &table["modifier"];
        for pool in table["pools"].as_array().into_iter().flatten() {
            if !pool["condition"].is_null() && !self.condition(&pool["condition"]) {
                continue;
            }
            // LootPool.addRandomItems: rolls draws before bonusRolls.
            let rolls = self.int(&pool["rolls"]);
            let bonus = if pool["bonus_rolls"].is_null() {
                0.0
            } else {
                self.float(&pool["bonus_rolls"])
            };
            let rolls = rolls + (bonus * self.luck).floor() as i32;
            for _ in 0..rolls {
                self.add_random_item(pool, &mut |c, stack| {
                    let stack = c.modify(&pool["modifier"], stack);
                    let stack = c.modify(table_modifier, stack);
                    sink(c, stack);
                });
            }
        }
        self.visited.pop();
    }
    /// LootPool.addRandomItem.
    fn add_random_item(&mut self, pool: &Value, sink: &mut Sink<'_, R>) {
        let mut valid: Vec<Choice<'_>> = Vec::new();
        for entry in pool["entries"].as_array().into_iter().flatten() {
            self.expand(entry, &mut valid);
        }
        // EntryBase.getWeight: max(floor(weight + quality * luck), 0).
        let luck = self.luck;
        let weight = |c: &Choice<'_>| {
            let e = c.entry;
            let w = int_value(&e["weight"]).unwrap_or(1) as f32
                + int_value(&e["quality"]).unwrap_or(0) as f32 * luck;
            w.floor().max(0.0) as i32
        };
        let total: i64 = valid.iter().map(|e| i64::from(weight(e))).sum();
        if total == 0 || valid.is_empty() {
            return;
        }
        let chosen = if valid.len() == 1 {
            valid.swap_remove(0)
        } else {
            let mut index = weight_draw(&mut self.random, total);
            let Some(at) = valid.iter().position(|e| {
                index -= i64::from(weight(e));
                index < 0
            }) else {
                return;
            };
            valid.swap_remove(at)
        };
        self.create(&chosen, sink);
    }
    /// LootPoolEntryContainer.expand: the singleton entries that can run.
    fn expand<'v>(&mut self, entry: &'v Value, out: &mut Vec<Choice<'v>>) -> bool {
        if !entry["condition"].is_null() && !self.condition(&entry["condition"]) {
            return false;
        }
        let children = || entry["children"].as_array().into_iter().flatten();
        match entry["type"].as_str().unwrap_or("") {
            "minecraft:alternatives" => children().any(|c| self.expand(c, out)),
            "minecraft:group" => {
                for c in children() {
                    self.expand(c, out);
                }
                true
            }
            "minecraft:sequence" => {
                for c in children() {
                    if !self.expand(c, out) {
                        return false;
                    }
                }
                true
            }
            "minecraft:item" | "minecraft:empty" | "minecraft:loot_table" => {
                if int_value(&entry["weight"]).unwrap_or(1) > 0 {
                    out.push(Choice { entry, item: None });
                }
                true
            }
            // TagEntry: one choice per item when expanded, else one for all.
            "minecraft:tag" => {
                if entry["expand"].as_bool().unwrap_or(false) {
                    let items = self.data.holder_set("item", &entry["items"]);
                    for item in items {
                        if int_value(&entry["weight"]).unwrap_or(1) > 0 {
                            out.push(Choice {
                                entry,
                                item: Some(item),
                            });
                        }
                    }
                    true
                } else {
                    if int_value(&entry["weight"]).unwrap_or(1) > 0 {
                        out.push(Choice { entry, item: None });
                    }
                    true
                }
            }
            _ => false,
        }
    }
    /// LootPoolEntry.createItemStack with the entry's modifier.
    fn create(&mut self, choice: &Choice<'_>, sink: &mut Sink<'_, R>) {
        let entry = choice.entry;
        let modifier = &entry["modifier"];
        let mut out = |c: &mut Context<'_, R>, stack: LootStack| {
            let stack = c.modify(modifier, stack);
            sink(c, stack);
        };
        match entry["type"].as_str().unwrap_or("") {
            "minecraft:item" => {
                let stack = LootStack::new(entry["name"].as_str().unwrap_or("minecraft:air"));
                out(self, stack);
            }
            "minecraft:tag" => match &choice.item {
                Some(item) => out(self, LootStack::new(item)),
                None => {
                    for item in self.data.holder_set("item", &entry["items"]) {
                        out(self, LootStack::new(&item));
                    }
                }
            },
            "minecraft:loot_table" => match &entry["value"] {
                Value::String(name) => {
                    if let Some(table) = self.data.tables.get(name) {
                        self.table_raw(name, table, &mut out);
                    }
                }
                inline @ Value::Object(_) => self.table_raw("<inline>", inline, &mut out),
                _ => {}
            },
            _ => {}
        }
    }
}
/// A pool entry that can be chosen (an expanded tag entry names its item).
struct Choice<'v> {
    entry: &'v Value,
    item: Option<String>,
}
/// `SetEnchantmentsFunction.run`: set each enchantment in `map` to its level
/// and keep the others (a book transmutes to an enchanted book first).
fn set_enchantments(
    stack: &mut LootStack,
    map: &serde_json::Map<String, serde_json::Value>,
    mut level: impl FnMut(&serde_json::Value) -> i32,
) {
    if stack.item == "minecraft:book" {
        stack.item = "minecraft:enchanted_book".into();
    }
    for (name, value) in map {
        enchant(stack, name, level(value).max(0));
    }
}

fn enchant(stack: &mut LootStack, name: &str, level: i32) {
    match stack.enchantments.iter_mut().find(|(n, _)| n == name) {
        Some(slot) => slot.1 = level,
        None => stack.enchantments.push((name.to_owned(), level)),
    }
}

#[cfg(test)]
mod namespace_tests {
    use super::*;

    #[test]
    fn conditional_loot_selection_and_cache_follow_the_owning_inventory() {
        let root =
            std::env::temp_dir().join(format!("sunrise-loot-conditions-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("data/demo/loot_table")).unwrap();
        fs::write(
            root.join("data/demo/loot_table/replaced.json"),
            r#"{"pools":[]}"#,
        )
        .unwrap();
        let conditional = br#"{"neoforge:conditions":[{"type":"neoforge:mod_loaded","modid":"package_id"}],"pools":[]}"#.to_vec();
        fs::write(root.join("data/demo/loot_table/base.json"), &conditional).unwrap();
        let files = vec![
            ("loot_table/demo:replaced".into(), vec![br#"{"pools":[]}"#.to_vec(), conditional]),
            ("loot_table/demo:unknown".into(), vec![br#"{"neoforge:conditions":[{"type":"unsupported"}],"pools":[]}"#.to_vec()]),
            ("tags/demo:item/food".into(), vec![
                br#"{"values":["minecraft:bread"]}"#.to_vec(),
                br#"{"neoforge:conditions":[{"type":"unsupported"}],"replace":true,"values":["minecraft:stone"]}"#.to_vec(),
            ]),
            ("tags/demo:item/absent".into(), vec![br#"{"neoforge:conditions":[{"type":"unsupported"}],"values":[]}"#.to_vec()]),
        ];
        let enabled = crate::conditions::LoadConditions::new(["package_id"]);
        let off = PackOverlay {
            files: &files,
            ..PackOverlay::default()
        };
        let on = PackOverlay {
            files: &files,
            conditions: &enabled,
            ..PackOverlay::default()
        };
        let absent = shared_tables(&root, &off).unwrap();
        assert!(!absent.contains_key("demo:base"));
        assert!(!absent.contains_key("demo:replaced")); // No lower-pack fallback.
        let present = shared_tables(&root, &on).unwrap();
        assert!(!Arc::ptr_eq(&absent, &present));
        assert!(present.contains_key("demo:base"));
        assert!(present.contains_key("demo:replaced"));
        assert!(!present.contains_key("demo:unknown"));
        assert!(Arc::ptr_eq(&absent, &shared_tables(&root, &off).unwrap()));
        fs::write(root.join("items.json"), r#"{"minecraft:stone":{}}"#).unwrap();
        let defaults = crate::item_defaults::read(&root).unwrap();
        let loot = LootData::load(&root, &off, &defaults).unwrap();
        assert_eq!(loot.tags["item"]["demo:food"], ["minecraft:stone"]);
        assert!(loot.tags["item"].contains_key("demo:absent"));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn damage_predicate_reads_only_bound_tags_of_the_frozen_registry() {
        let root = std::env::temp_dir().join(format!("sunrise-loot-damage-{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        fs::write(
            root.join("items.json"),
            r#"{"minecraft:stick":{},"minecraft:paper":{}}"#,
        )
        .unwrap();
        let defaults = crate::item_defaults::read(&root).unwrap();
        let initial = vec![(
            "damage_type/test:hit".into(),
            vec![br#"{"message_id":"hit","scaling":"never","exhaustion":0}"#.to_vec()],
        )];
        let damage = crate::damage_source::Catalog::default()
            .with_packs(&root, &PackOverlay::new(&initial))
            .unwrap();
        let pool = |tag, item| {
            serde_json::json!({
                "rolls": 1,
                "condition": {"type":"minecraft:damage_source_properties", "predicate":{
                    "tags":[{"id":tag,"expected":true}]
                }},
                "entries": [{"type":"minecraft:item","name":item}]
            })
        };
        let files = vec![
            (
                "tags/test:damage_type/good".into(),
                vec![br#"{"values":["test:hit"]}"#.to_vec()],
            ),
            (
                "tags/test:damage_type/broken".into(),
                vec![br#"{"values":["test:hit","test:absent"]}"#.to_vec()],
            ),
            (
                "loot_table/test:drop".into(),
                vec![
                    serde_json::to_vec(&serde_json::json!({"pools":[
                        pool("#test:good", "minecraft:stick"),
                        pool("#test:broken", "minecraft:paper"),
                    ]}))
                    .unwrap(),
                ],
            ),
        ];
        // The original pack no longer supplies the definition, but reload
        // retains the damage registry and binds only these new tag files.
        let overlay = PackOverlay::new(&files);
        let damage = damage.reload_tags(&root, &overlay).unwrap();
        let loot =
            LootData::load_with_damage(&root, &overlay, &defaults, &damage, &[], None).unwrap();
        let params = EntityLootParams {
            damage: Some(LootDamage {
                kind: "test:hit".into(),
                source: None,
                direct: None,
                is_direct: true,
            }),
            ..EntityLootParams::default()
        };
        let mut random = sunrise_core::random::LegacyRandom::new(1);
        let drops = loot.roll_entity("test:drop", &mut random, &params);
        assert_eq!(
            drops
                .iter()
                .map(|stack| stack.item.as_str())
                .collect::<Vec<_>>(),
            ["minecraft:stick"]
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn set_enchantments_replaces_the_levels() {
        let mut stack = LootStack::new("minecraft:book");
        stack.enchantments.push(("minecraft:sharpness".into(), 1));
        stack.enchantments.push(("minecraft:mending".into(), 1));
        let map = serde_json::json!({"minecraft:sharpness": 2, "minecraft:unbreaking": 3});
        set_enchantments(&mut stack, map.as_object().unwrap(), |value| {
            value.as_i64().unwrap_or(0) as i32
        });
        assert_eq!(&*stack.item, "minecraft:enchanted_book");
        assert_eq!(
            stack.enchantments,
            [
                ("minecraft:sharpness".to_owned(), 2),
                ("minecraft:mending".to_owned(), 1),
                ("minecraft:unbreaking".to_owned(), 3),
            ]
        );
    }

    /// The same root and packs share one map while it is held; other packs
    /// get their own.
    #[test]
    fn loot_tables_are_shared_per_root_and_packs() {
        let root = std::env::temp_dir().join(format!("sunrise-loot-share-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("data/minecraft/loot_table/chests")).unwrap();
        fs::write(
            root.join("data/minecraft/loot_table/chests/a.json"),
            r#"{"pools": []}"#,
        )
        .unwrap();
        let first = shared_tables(&root, &PackOverlay::NONE).unwrap();
        let again = shared_tables(&root, &PackOverlay::NONE).unwrap();
        assert!(Arc::ptr_eq(&first, &again));
        assert!(first.contains_key("minecraft:chests/a"));
        let files = [(
            "loot_table/minecraft:chests/b".to_owned(),
            vec![br#"{"pools": []}"#.to_vec()],
        )];
        let packs = shared_tables(&root, &PackOverlay::new(&files)).unwrap();
        assert!(!Arc::ptr_eq(&first, &packs));
        assert!(packs.contains_key("minecraft:chests/b"));
        // A table changed at the same path while `first` is still held: the
        // new file is read, not the held map.
        fs::write(
            root.join("data/minecraft/loot_table/chests/a.json"),
            r#"{"pools": [], "random_sequence": "minecraft:chests/a"}"#,
        )
        .unwrap();
        let changed = shared_tables(&root, &PackOverlay::NONE).unwrap();
        assert!(!Arc::ptr_eq(&first, &changed));
        assert!(
            changed["minecraft:chests/a"]
                .get("random_sequence")
                .is_some()
        );
        assert!(first["minecraft:chests/a"].get("random_sequence").is_none());
        let _ = fs::remove_dir_all(&root);
    }

    /// A table kept as its text reads back as the file's JSON (floats, big
    /// integers, nesting, key order); a file that is not JSON still fails
    /// the load.
    #[test]
    fn loot_tables_read_back_as_loaded() {
        let root = std::env::temp_dir().join(format!("sunrise-loot-text-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let dir = root.join("data/minecraft/loot_table/blocks");
        fs::create_dir_all(&dir).unwrap();
        let table = r#"{"type": "minecraft:block", "pools": [{"rolls": 1.5,
            "bonus_rolls": 0.1, "entries": [{"type": "minecraft:item", "name": "minecraft:stone",
            "weight": 9007199254740993, "functions": [{"function": "minecraft:set_count",
            "count": {"type": "minecraft:uniform", "min": -2.25e-7, "max": 1e300}}]}]}],
            "z": null, "a": [true, false, "\u00e9\n"]}"#;
        fs::write(dir.join("stone.json"), table).unwrap();
        let tables = shared_tables(&root, &PackOverlay::NONE).unwrap();
        let expected: Value = serde_json::from_str(table).unwrap();
        assert_eq!(tables.get("minecraft:blocks/stone"), Some(&expected));
        assert_eq!(tables.len(), 1);
        assert!(tables.get("minecraft:blocks/dirt").is_none());
        drop(tables);
        fs::write(dir.join("dirt.json"), r#"{"pools": [}"#).unwrap();
        assert!(shared_tables(&root, &PackOverlay::NONE).is_err());
        let _ = fs::remove_dir_all(&root);
    }

    /// A content mod's enchantments (`data/<ns>/enchantment/`) load beside
    /// vanilla's, and a world's pack replaces one.
    #[test]
    fn loads_every_namespace_enchantments() {
        let root =
            std::env::temp_dir().join(format!("sunrise-loot-enchant-ns-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let files = [
            ("items.json", r#"{"minecraft:diamond_hoe": {}}"#),
            ("data/harvestmod/enchantment/tools/broken.json", "{"),
            (
                "data/minecraft/enchantment/mending.json",
                r#"{"supported_items": "minecraft:diamond_hoe", "max_level": 1}"#,
            ),
            (
                "data/harvestmod/enchantment/scythe.json",
                r#"{"supported_items": "minecraft:diamond_hoe", "max_level": 3}"#,
            ),
            (
                "data/harvestmod/enchantment/tools/sweep.json",
                r#"{"supported_items": "minecraft:diamond_hoe", "max_level": 1}"#,
            ),
        ];
        for (name, text) in files {
            let path = root.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        // A valid folder or namespace named enchantment must not change another kind's error policy.
        let unrelated = root.join("data/enchantment/recipe/enchantment/broken.json");
        fs::create_dir_all(unrelated.parent().unwrap()).unwrap();
        fs::write(&unrelated, b"{").unwrap();
        assert!(load_kind(&root.join("data"), "recipe", &mut HashMap::new()).is_err());
        fs::remove_file(unrelated).unwrap();
        let defaults = crate::item_defaults::read(&root).unwrap();
        let data = LootData::load(&root, &PackOverlay::NONE, &defaults).unwrap();
        let level = |data: &LootData, name: &str| {
            data.enchantments
                .iter()
                .find(|e| e.name == name)
                .map(|e| e.max_level)
        };
        assert_eq!(level(&data, "minecraft:mending"), Some(1));
        assert_eq!(level(&data, "harvestmod:scythe"), Some(3));
        assert_eq!(level(&data, "harvestmod:tools/broken"), None);
        assert_eq!(level(&data, "harvestmod:tools/sweep"), Some(1));
        let pack = vec![(
            "enchantment/harvestmod:scythe".to_owned(),
            vec![br#"{"supported_items": "minecraft:diamond_hoe", "max_level": 5}"#.to_vec()],
        )];
        let data = LootData::load(&root, &PackOverlay::new(&pack), &defaults).unwrap();
        assert_eq!(level(&data, "harvestmod:scythe"), Some(5));
        let _ = fs::remove_dir_all(&root);
    }

    /// A content mods' root: the mods' loot tables and tags load beside
    /// vanilla's, under their own namespaces.
    #[test]
    fn loads_every_namespace() {
        let root = std::env::temp_dir().join(format!("sunrise-loot-ns-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let files = [
            ("items.json", r#"{"minecraft:bread": {}}"#),
            (
                "data/minecraft/loot_table/chests/village.json",
                r#"{"pools": []}"#,
            ),
            (
                "data/kaisyn/loot_table/village/forest/house.json",
                r#"{"pools": []}"#,
            ),
            (
                "data/kaisyn/tags/item/food.json",
                r#"{"values": ["minecraft:bread"]}"#,
            ),
        ];
        for (name, text) in files {
            let path = root.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        let defaults = crate::item_defaults::read(&root).unwrap();
        let data = LootData::load(&root, &PackOverlay::NONE, &defaults).unwrap();
        assert!(data.has_table("minecraft:chests/village"));
        assert!(data.has_table("kaisyn:village/forest/house"));
        assert!(!data.has_table("minecraft:village/forest/house"));
        assert!(data.in_tag("item", "kaisyn:food", "minecraft:bread"));
        // Rolls and weights written as floats (Towns and Towers' tables).
        let table = r#"{"pools": [{"rolls": {"type": "minecraft:uniform", "min": 3.0, "max": 3.0},
            "entries": [{"type": "minecraft:item", "name": "minecraft:bread", "weight": 2.0}]}]}"#;
        fs::write(
            root.join("data/kaisyn/loot_table/village/forest/house.json"),
            table,
        )
        .unwrap();
        let data = LootData::load(&root, &PackOverlay::NONE, &defaults).unwrap();
        let filled = data.fill("kaisyn:village/forest/house", 1, 27, None);
        let count: i32 = filled.iter().flatten().map(|s| s.count).sum();
        assert_eq!(count, 3);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn component_functions_decode_json_to_ordered_nbt_patches() {
        let root =
            std::env::temp_dir().join(format!("sunrise-loot-patches-{}", std::process::id()));
        let table = r#"{"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:stone","modifier":[
            {"type":"minecraft:set_components","components":{"test:value":7}},
            {"type":"minecraft:set_components","components":{"test:value":null}},
            {"type":"minecraft:set_components","components":{"test:value":[7]}}
        ]}]}]}"#;
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("items.json"), r#"{"minecraft:stone":{}}"#).unwrap();
        let defaults = crate::item_defaults::read(&root).unwrap();
        let mut data = LootData::load(&root, &PackOverlay::NONE, &defaults).unwrap();
        // This pins permissive evaluator patch ordering, not pack codec acceptance.
        data.tables = Arc::new(
            [(
                "minecraft:patches".into(),
                serde_json::from_str(table).unwrap(),
            )]
            .into_iter()
            .collect(),
        );
        let filled = data.fill("minecraft:patches", 7, 27, None);
        let stack = filled.iter().flatten().next().unwrap();
        assert_eq!(
            stack.components,
            vec![
                ("test:value".into(), Some(Tag::Byte(7))),
                ("test:value".into(), None),
                ("test:value".into(), Some(Tag::List(vec![Tag::Byte(7)]))),
            ]
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn component_aliases_and_removals_follow_json_member_order() {
        let root =
            std::env::temp_dir().join(format!("sunrise-ordered-loot-patch-{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("items.json"), r#"{"minecraft:bread":{}}"#).unwrap();
        fs::write(
            root.join("registries.json"),
            r#"{"minecraft:data_component_type":{"entries":{"minecraft:villager_food":{}}}}"#,
        )
        .unwrap();
        let defaults = crate::item_defaults::read(&root).unwrap();
        let load = |patch| {
            let files = [("loot_table/test:meal".to_owned(), vec![format!(r#"{{"pools":[{{"rolls":1,"entries":[{{"type":"minecraft:item","name":"minecraft:bread","modifier":{{"type":"minecraft:set_components","components":{{{patch}}}}}}}]}}]}}"#).into_bytes()])];
            LootData::load(&root, &PackOverlay::new(&files), &defaults)
        };
        let roll = |patch| {
            let data = load(patch).unwrap();
            data.roll("test:meal", &mut LegacyRandom::new(1), 0.0, None, None)[0]
                .components
                .clone()
        };
        let food = (
            "minecraft:villager_food".into(),
            Some(Tag::compound([("nutrition", Tag::Byte(7))])),
        );
        let removal = (
            "!minecraft:villager_food".into(),
            Some(Tag::Compound(Default::default())),
        );
        assert_eq!(
            roll(r#""minecraft:villager_food":{"nutrition":7},"!villager_food":{}"#),
            [removal]
        );
        assert_eq!(
            roll(r#""!villager_food":{},"minecraft:villager_food":{"nutrition":7}"#),
            [food]
        );
        for (patch, expected) in [
            (
                r#""!villager_food":0"#,
                "removal of minecraft:villager_food requires an object",
            ),
            (
                r#""other:unknown":{}"#,
                "unknown component ID other:unknown",
            ),
        ] {
            let error = load(patch)
                .err()
                .expect("the malformed patch must refuse loading")
                .to_string();
            assert!(error.contains(expected), "{error}");
        }
        fs::remove_dir_all(root).unwrap();
    }

    /// `SetInstrumentFunction`: a goat horn from a loot table gets one of the options as its instrument.
    /// `SetCustomModelDataFunction`: each of the model data's four lists goes
    /// through its `ListOperation` over the component the stack already has -
    /// floats appended, flags and strings replaced, a colour inserted first -
    /// and the lists no operation names are left as the earlier function wrote
    /// them.
    #[test]
    fn set_custom_model_data_applies_each_list_operation() {
        let root = std::env::temp_dir().join(format!("sunrise-loot-cmd-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let table = r#"{"pools": [{"rolls": 1, "entries": [{"type": "minecraft:item", "name": "minecraft:stick",
            "modifier": [
                {"type": "minecraft:set_components", "components": {"minecraft:custom_model_data": {"floats": [1.0], "strings": ["old"]}}},
                {"type": "minecraft:set_components", "components": {"minecraft:custom_model_data": {"floats": [3.0], "strings": ["old"]}}},
                {"type": "minecraft:set_custom_model_data",
                 "floats": {"mode": "append", "values": [{"type": "minecraft:constant", "value": 2.0}]},
                 "flags": {"mode": "replace_all", "values": [true]},
                 "strings": {"mode": "replace_all", "values": ["new"]},
                 "colors": {"mode": "insert", "offset": 0, "values": [{"type": "minecraft:constant", "value": 16711680}]}}
            ]}]}]}"#;
        let files = [
            ("items.json", r#"{"minecraft:stick": {}}"#),
            ("data/minecraft/loot_table/chests/model.json", table),
        ];
        for (name, text) in files {
            let path = root.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        let data = LootData::load(
            &root,
            &PackOverlay::NONE,
            &crate::item_defaults::read(&root).unwrap(),
        )
        .unwrap();
        let filled = data.fill("minecraft:chests/model", 3, 27, None);
        let stack = filled.iter().flatten().next().expect("a stick");
        let component: Vec<_> = stack
            .components
            .iter()
            .filter(|(k, _)| k == "minecraft:custom_model_data")
            .collect();
        assert_eq!(component.len(), 1, "{:?}", stack.components);
        let component =
            sunrise_core::json_nbt::tag_to_json(component[0].1.as_ref().unwrap()).unwrap();
        assert_eq!(component["floats"], serde_json::json!([3.0, 2.0]));
        let Some(Tag::Compound(fields)) = &stack
            .components
            .iter()
            .find(|(id, _)| id == "minecraft:custom_model_data")
            .unwrap()
            .1
        else {
            panic!("model data must be a compound")
        };
        assert_eq!(
            fields.get(&"flags".into()),
            Some(&Tag::List(vec![Tag::Byte(1)]))
        );
        assert_eq!(component["strings"], serde_json::json!(["new"]));
        assert_eq!(component["colors"], serde_json::json!([16711680]));
        let _ = fs::remove_dir_all(&root);
    }

    /// The edges `ListOperation` names but a table rarely reaches: a section
    /// replacement of a known size, and an offset past the end, which vanilla
    /// logs and ignores instead of failing the roll.
    #[test]
    fn list_operations_replace_a_section_and_ignore_a_far_offset() {
        let int = |v: &Value| v.as_i64().unwrap() as i32;
        let section = serde_json::json!({
            "mode": "replace_section", "offset": 1, "size": 1, "values": [9],
        });
        assert_eq!(list_operation(&section, vec![1, 2, 3], int), [1, 9, 3]);
        // No size: the new values' own length.
        let section = serde_json::json!({"mode": "replace_section", "offset": 0, "values": [7, 8]});
        assert_eq!(list_operation(&section, vec![1, 2, 3], int), [7, 8, 3]);
        // Past the end: nothing changes.
        let past = serde_json::json!({"mode": "insert", "offset": 9, "values": [4]});
        assert_eq!(list_operation(&past, vec![1, 2], int), [1, 2]);
        // A mode the codec would refuse reads as a replacement.
        let unknown = serde_json::json!({"mode": "sideways", "values": [5]});
        assert_eq!(list_operation(&unknown, vec![1, 2], int), [5]);
    }

    /// `SetLoreFunction`: a loot table's lines join the `minecraft:lore`
    /// component an earlier function wrote when the mode appends, and are the
    /// whole list when it does not; the item layer reads the component back
    /// for the tooltip.
    #[test]
    fn set_lore_appends_and_replaces_the_lore_lines() {
        let root = std::env::temp_dir().join(format!("sunrise-loot-lore-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let table = r#"{"pools": [{"rolls": 1, "entries": [{"type": "minecraft:item", "name": "minecraft:stick",
            "modifier": [
                {"type": "minecraft:set_components", "components": {"minecraft:lore": [{"text": "old"}]}},
                {"type": "minecraft:set_lore", "mode": "append", "lore": [{"text": "new"}]}
            ]}]}]}"#;
        let files = [
            ("items.json", r#"{"minecraft:stick": {}}"#),
            ("data/minecraft/loot_table/chests/lore.json", table),
        ];
        for (name, text) in files {
            let path = root.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        let data = LootData::load(
            &root,
            &PackOverlay::NONE,
            &crate::item_defaults::read(&root).unwrap(),
        )
        .unwrap();
        let filled = data.fill("minecraft:chests/lore", 3, 27, None);
        let stack = filled.iter().flatten().next().expect("a stick");
        let component: Vec<_> = stack
            .components
            .iter()
            .filter(|(k, _)| k == "minecraft:lore")
            .collect();
        assert_eq!(component.len(), 1, "{:?}", stack.components);
        assert_eq!(
            sunrise_core::json_nbt::tag_to_json(component[0].1.as_ref().unwrap()).unwrap(),
            serde_json::json!([{"text": "old"}, {"text": "new"}])
        );
        // `replace_all`: the function's lines are the whole list.
        fs::write(
            root.join("data/minecraft/loot_table/chests/lore.json"),
            table.replace(r#""mode": "append""#, r#""mode": "replace_all""#),
        )
        .unwrap();
        let data = LootData::load(
            &root,
            &PackOverlay::NONE,
            &crate::item_defaults::read(&root).unwrap(),
        )
        .unwrap();
        let filled = data.fill("minecraft:chests/lore", 3, 27, None);
        let stack = filled.iter().flatten().next().expect("a stick");
        let component: Vec<_> = stack
            .components
            .iter()
            .filter(|(k, _)| k == "minecraft:lore")
            .collect();
        assert_eq!(
            sunrise_core::json_nbt::tag_to_json(component[0].1.as_ref().unwrap()).unwrap(),
            serde_json::json!([{"text": "new"}])
        );
        let _ = fs::remove_dir_all(&root);
    }

    /// `SetBannerPatternFunction`: a banner from a loot table gets the layers
    /// the table names - over the ones an earlier function wrote when the
    /// function appends, and alone when it does not.
    #[test]
    fn set_banner_pattern_writes_the_layers() {
        let root = std::env::temp_dir().join(format!("sunrise-loot-banner-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let table = r#"{"pools": [{"rolls": 1, "entries": [{"type": "minecraft:item", "name": "minecraft:white_banner",
            "modifier": [
                {"type": "minecraft:set_components", "components": {"minecraft:banner_patterns": [{"pattern": "minecraft:stripe_bottom", "color": "red"}]}},
                {"type": "minecraft:set_banner_pattern", "append": true,
                 "patterns": [{"pattern": "minecraft:border", "color": "blue"}]}
            ]}]}]}"#;
        let files = [
            ("items.json", r#"{"minecraft:white_banner": {}}"#),
            ("data/minecraft/loot_table/chests/banner.json", table),
        ];
        for (name, text) in files {
            let path = root.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        let data = LootData::load(
            &root,
            &PackOverlay::NONE,
            &crate::item_defaults::read(&root).unwrap(),
        )
        .unwrap();
        let filled = data.fill("minecraft:chests/banner", 5, 27, None);
        let banner = filled.iter().flatten().next().expect("a banner");
        let component: Vec<_> = banner
            .components
            .iter()
            .filter(|(k, _)| k == "minecraft:banner_patterns")
            .collect();
        assert_eq!(component.len(), 1, "{:?}", banner.components);
        assert_eq!(
            sunrise_core::json_nbt::tag_to_json(component[0].1.as_ref().unwrap()).unwrap(),
            serde_json::json!([
                {"pattern": "minecraft:stripe_bottom", "color": "red"},
                {"pattern": "minecraft:border", "color": "blue"},
            ])
        );
        // Without `append` the function's layers are the whole list.
        let table = table.replace(r#""append": true,"#, r#""append": false,"#);
        fs::write(
            root.join("data/minecraft/loot_table/chests/banner.json"),
            table,
        )
        .unwrap();
        let data = LootData::load(
            &root,
            &PackOverlay::NONE,
            &crate::item_defaults::read(&root).unwrap(),
        )
        .unwrap();
        let filled = data.fill("minecraft:chests/banner", 5, 27, None);
        let banner = filled.iter().flatten().next().expect("a banner");
        let component: Vec<_> = banner
            .components
            .iter()
            .filter(|(k, _)| k == "minecraft:banner_patterns")
            .collect();
        assert_eq!(
            sunrise_core::json_nbt::tag_to_json(component[0].1.as_ref().unwrap()).unwrap(),
            serde_json::json!([{"pattern": "minecraft:border", "color": "blue"}])
        );
        let _ = fs::remove_dir_all(&root);
    }

    /// `SetBookCoverFunction`: a written book from a loot table carries the
    /// title (raw text) and author the table names, over a component that is
    /// already there, keeping its pages.
    #[test]
    fn set_book_cover_titles_the_written_book() {
        let root = std::env::temp_dir().join(format!("sunrise-loot-book-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let table = r#"{"pools": [{"rolls": 1, "entries": [{"type": "minecraft:item", "name": "minecraft:written_book",
            "modifier": [
                {"type": "minecraft:set_components", "components": {"minecraft:written_book_content": {"title": {"raw": "Old"}, "author": "Nobody", "pages": [{"raw": "page one"}]}}},
                {"type": "minecraft:set_book_cover", "title": {"raw": "A Guide"}, "author": "Cartographer", "generation": 2}
            ]}]}]}"#;
        let files = [
            ("items.json", r#"{"minecraft:written_book": {}}"#),
            ("data/minecraft/loot_table/chests/book.json", table),
        ];
        for (name, text) in files {
            let path = root.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        let data = LootData::load(
            &root,
            &PackOverlay::NONE,
            &crate::item_defaults::read(&root).unwrap(),
        )
        .unwrap();
        let filled = data.fill("minecraft:chests/book", 7, 27, None);
        let book = filled.iter().flatten().next().expect("a book");
        let content: Vec<_> = book
            .components
            .iter()
            .filter(|(k, _)| k == "minecraft:written_book_content")
            .collect();
        assert_eq!(content.len(), 1, "{:?}", book.components);
        let content = sunrise_core::json_nbt::tag_to_json(content[0].1.as_ref().unwrap()).unwrap();
        assert_eq!(content["title"]["raw"], "A Guide");
        assert_eq!(content["author"], "Cartographer");
        assert_eq!(content["generation"], 2);
        // The pages an earlier function wrote are still the book's.
        assert_eq!(content["pages"][0]["raw"], "page one");
        let _ = fs::remove_dir_all(&root);
    }

    /// `SetWrittenBookPagesFunction`: the function's pages go through its
    /// `ListOperation` over the written book content an earlier function
    /// wrote, keeping the title and author; the item layer reads the content
    /// into the book's fields.
    #[test]
    fn set_written_book_pages_applies_the_page_operation() {
        let root = std::env::temp_dir().join(format!("sunrise-loot-pages-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let table = r#"{"pools": [{"rolls": 1, "entries": [{"type": "minecraft:item", "name": "minecraft:written_book",
            "modifier": [
                {"type": "minecraft:set_components", "components": {"minecraft:written_book_content": {"title": {"raw": "A Guide"}, "author": "Cartographer", "pages": [{"raw": "page one"}]}}},
                {"type": "minecraft:set_written_book_pages", "mode": "append", "pages": [{"raw": "page two"}]}
            ]}]}]}"#;
        let files = [
            ("items.json", r#"{"minecraft:written_book": {}}"#),
            ("data/minecraft/loot_table/chests/pages.json", table),
        ];
        for (name, text) in files {
            let path = root.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        let data = LootData::load(
            &root,
            &PackOverlay::NONE,
            &crate::item_defaults::read(&root).unwrap(),
        )
        .unwrap();
        let filled = data.fill("minecraft:chests/pages", 11, 27, None);
        let book = filled.iter().flatten().next().expect("a book");
        let content: Vec<_> = book
            .components
            .iter()
            .filter(|(k, _)| k == "minecraft:written_book_content")
            .collect();
        assert_eq!(content.len(), 1, "{:?}", book.components);
        assert_eq!(
            sunrise_core::json_nbt::tag_to_json(content[0].1.as_ref().unwrap()).unwrap(),
            serde_json::json!({
                "title": {"raw": "A Guide"},
                "author": "Cartographer",
                "pages": [{"raw": "page one"}, {"raw": "page two"}],
            })
        );
        // `replace_all`: the function's pages are the whole list.
        fs::write(
            root.join("data/minecraft/loot_table/chests/pages.json"),
            table.replace(r#""mode": "append""#, r#""mode": "replace_all""#),
        )
        .unwrap();
        let data = LootData::load(
            &root,
            &PackOverlay::NONE,
            &crate::item_defaults::read(&root).unwrap(),
        )
        .unwrap();
        let filled = data.fill("minecraft:chests/pages", 11, 27, None);
        let book = filled.iter().flatten().next().expect("a book");
        let content: Vec<_> = book
            .components
            .iter()
            .filter(|(k, _)| k == "minecraft:written_book_content")
            .collect();
        assert_eq!(
            sunrise_core::json_nbt::tag_to_json(content[0].1.as_ref().unwrap()).unwrap(),
            serde_json::json!({
                "title": {"raw": "A Guide"},
                "author": "Cartographer",
                "pages": [{"raw": "page two"}],
            })
        );
        let _ = fs::remove_dir_all(&root);
    }

    /// `SetInstrumentFunction`: a goat horn from a loot table gets one of the options as its instrument.
    #[test]
    fn set_instrument_picks_one_of_its_options() {
        let root = std::env::temp_dir().join(format!("sunrise-loot-horn-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let table = r##"{"pools": [{"rolls": 1, "entries": [{"type": "minecraft:item", "name": "minecraft:goat_horn",
            "modifier": [{"type": "minecraft:set_instrument", "options": ["minecraft:ponder_goat_horn", "minecraft:sing_goat_horn"]}]}]}]}"##;
        let files = [
            ("items.json", r#"{"minecraft:goat_horn": {}}"#),
            ("data/minecraft/loot_table/chests/horn.json", table),
        ];
        for (name, text) in files {
            let path = root.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        let defaults = crate::item_defaults::read(&root).unwrap();
        let data = LootData::load(&root, &PackOverlay::NONE, &defaults).unwrap();
        let mut seen = std::collections::BTreeSet::new();
        for seed in (0..40).map(|n| n * 7_919) {
            let filled = data.fill("minecraft:chests/horn", seed, 27, None);
            let horn = filled.iter().flatten().next().expect("a horn");
            let instrument: Vec<_> = horn
                .components
                .iter()
                .filter(|(k, _)| k == "minecraft:instrument")
                .collect();
            assert_eq!(instrument.len(), 1, "{:?}", horn.components);
            seen.insert(match &instrument[0].1 {
                Some(Tag::String(id)) => id.to_string_lossy(),
                _ => panic!("instrument"),
            });
        }
        assert_eq!(
            seen.into_iter().collect::<Vec<_>>(),
            ["minecraft:ponder_goat_horn", "minecraft:sing_goat_horn"]
        );
        let _ = fs::remove_dir_all(&root);
    }

    // `content_id`'s tag key shape (`tags/<ns>:<registry>/<path>`) through
    // `tag_kind`: the id loses the registry segment, keeps the namespace.
    #[test]
    fn tag_kind_yields_tag_loader_ids_for_content_id_keys() {
        let overlay = PackOverlay {
            files: &[
                (
                    "tags/minecraft:item/food".to_owned(),
                    vec![br#"{"values": ["minecraft:bread"]}"#.to_vec()],
                ),
                (
                    "tags/minecraft:enchantment/trades/desert_common".to_owned(),
                    vec![br#"{"values": ["minecraft:infinity"]}"#.to_vec()],
                ),
            ],
            ..PackOverlay::default()
        };
        let item: Vec<_> = overlay.tag_kind("item").map(|(id, _)| id).collect();
        assert_eq!(item, ["minecraft:food"]);
        let enchantment: Vec<_> = overlay.tag_kind("enchantment").map(|(id, _)| id).collect();
        assert_eq!(enchantment, ["minecraft:trades/desert_common"]);
        // Another registry's files stay out.
        assert_eq!(overlay.tag_kind("instrument").count(), 0);
    }

    /// A pack's tag file joins the game's own in `TagLoader` order, and its
    /// `replace` drops what the lower sources put in.
    #[test]
    fn pack_tags_join_and_replace_the_game_own() {
        let root = std::env::temp_dir().join(format!("sunrise-loot-tag-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("data/minecraft/tags/item")).unwrap();
        fs::write(root.join("items.json"), r#"{"minecraft:apple":{},"minecraft:bread":{},"minecraft:cookie":{},"minecraft:kelp":{}}"#).unwrap();
        fs::write(
            root.join("data/minecraft/tags/item/food.json"),
            r#"{"values": ["minecraft:bread", "minecraft:cookie"]}"#,
        )
        .unwrap();
        let overlay = PackOverlay {
            files: &[(
                "tags/minecraft:item/food".to_owned(),
                vec![
                    br#"{"values": ["minecraft:kelp"]}"#.to_vec(),
                    br#"{"replace": true, "values": ["minecraft:apple"]}"#.to_vec(),
                ],
            )],
            ..PackOverlay::default()
        };
        let defaults = crate::item_defaults::read(&root).unwrap();
        let data = LootData::load(&root, &overlay, &defaults).unwrap();
        assert!(data.in_tag("item", "minecraft:food", "minecraft:apple"));
        assert!(!data.in_tag("item", "minecraft:food", "minecraft:bread"));
        assert!(!data.in_tag("item", "minecraft:food", "minecraft:kelp"));
        let _ = fs::remove_dir_all(&root);
    }
    /// A world pack's tag file (no `replace`, one optional entry that is not in the registry)
    /// joins the tag the game's own files define, for every registry `load_table_candidate` binds
    /// from files: the optional miss drops, the rest keep their layer order (`TagLoader.build`).
    #[test]
    fn pack_tag_files_reach_the_loot_readers_of_five_registries() {
        let root =
            std::env::temp_dir().join(format!("sunrise-loot-pack-tags-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let members = [
            ("predicate", r#"{"type": "minecraft:survives_explosion"}"#),
            ("item_modifier", r#"{"type": "minecraft:explosion_decay"}"#),
            (
                "enchantment",
                r#"{"supported_items": "minecraft:stick", "max_level": 1}"#,
            ),
            ("instrument", "{}"),
            ("worldgen/biome", "{}"),
        ];
        let mut overlay_files = Vec::new();
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("items.json"), r#"{"minecraft:stick": {}}"#).unwrap();
        for (registry, body) in members {
            for name in ["a", "b"] {
                let path = root.join(format!("data/test/{registry}/{name}.json"));
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::write(path, body).unwrap();
            }
            let path = root.join(format!("data/test/tags/{registry}/t.json"));
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, r#"{"values": ["test:a"]}"#).unwrap();
            overlay_files.push((
                format!("tags/test:{registry}/t"),
                vec![
                    br#"{"values": ["test:b", {"id": "test:ghost", "required": false}]}"#.to_vec(),
                ],
            ));
        }
        let overlay = PackOverlay {
            files: &overlay_files,
            ..PackOverlay::default()
        };
        let defaults = crate::item_defaults::read(&root).unwrap();
        let data = LootData::load(&root, &overlay, &defaults).unwrap();
        for (registry, _) in members {
            assert_eq!(
                data.tag(registry, "test:t"),
                ["test:a", "test:b"],
                "{registry}"
            );
        }
        let _ = fs::remove_dir_all(&root);
    }
    /// `ToggleTooltips`: a loot table's toggles show the components an earlier
    /// display hid and hide the ones it shows; the item layer reads the
    /// `minecraft:tooltip_display` component back for its tooltip.
    #[test]
    fn toggle_tooltips_rewrites_the_hidden_components() {
        let root =
            std::env::temp_dir().join(format!("sunrise-loot-tooltip-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let table = r#"{"pools": [{"rolls": 1, "entries": [{"type": "minecraft:item", "name": "minecraft:stick",
            "modifier": [
                {"type": "minecraft:set_components", "components": {"minecraft:tooltip_display": {"hidden_components": ["minecraft:enchantments"]}}},
                {"type": "minecraft:toggle_tooltips", "toggles": {"minecraft:enchantments": true, "minecraft:lore": false}}
            ]}]}]}"#;
        let files = [
            ("items.json", r#"{"minecraft:stick": {}}"#),
            ("data/minecraft/loot_table/chests/tooltip.json", table),
        ];
        for (name, text) in files {
            let path = root.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        let data = LootData::load(
            &root,
            &PackOverlay::NONE,
            &crate::item_defaults::read(&root).unwrap(),
        )
        .unwrap();
        let filled = data.fill("minecraft:chests/tooltip", 13, 27, None);
        let stack = filled.iter().flatten().next().expect("a stick");
        let display: Vec<_> = stack
            .components
            .iter()
            .filter(|(k, _)| k == "minecraft:tooltip_display")
            .collect();
        assert_eq!(display.len(), 1, "{:?}", stack.components);
        assert_eq!(
            sunrise_core::json_nbt::tag_to_json(display[0].1.as_ref().unwrap()).unwrap(),
            serde_json::json!({"hidden_components": ["minecraft:lore"]})
        );
        let _ = fs::remove_dir_all(&root);
    }

    /// `SetCustomDataFunction`: a loot table's compound merges into the
    /// `minecraft:custom_data` component an earlier function wrote, a nested
    /// compound key by key and a plain value replaced, the tag given as an
    /// object or as SNBT text; the item layer reads the component from `other`.
    #[test]
    fn set_custom_data_merges_into_the_component() {
        let root = std::env::temp_dir().join(format!("sunrise-loot-data-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let table = r#"{"pools": [{"rolls": 1, "entries": [{"type": "minecraft:item", "name": "minecraft:stick",
            "modifier": [
                {"type": "minecraft:set_components", "components": {"minecraft:custom_data": {"a": {"b": 1}, "c": 1}}},
                {"type": "minecraft:set_custom_data", "tag": {"a": {"d": 2}, "c": 2}},
                {"type": "minecraft:set_custom_data", "tag": "{a:{e:3b},f:\"x\"}"}
            ]}]}]}"#;
        let files = [
            ("items.json", r#"{"minecraft:stick": {}}"#),
            ("data/minecraft/loot_table/chests/data.json", table),
        ];
        for (name, text) in files {
            let path = root.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        let data = LootData::load(
            &root,
            &PackOverlay::NONE,
            &crate::item_defaults::read(&root).unwrap(),
        )
        .unwrap();
        let filled = data.fill("minecraft:chests/data", 17, 27, None);
        let stack = filled.iter().flatten().next().expect("a stick");
        let component: Vec<_> = stack
            .components
            .iter()
            .filter(|(k, _)| k == "minecraft:custom_data")
            .collect();
        assert_eq!(component.len(), 1, "{:?}", stack.components);
        assert_eq!(
            sunrise_core::json_nbt::tag_to_json(component[0].1.as_ref().unwrap()).unwrap(),
            serde_json::json!({"a": {"b": 1, "d": 2, "e": 3}, "c": 2, "f": "x"})
        );
        let _ = fs::remove_dir_all(&root);
    }
}

#[cfg(test)]
mod native_kinds_tests {
    use super::*;

    fn enchantable_probe(name: &str, item: &str, modifier: Value) -> LootData {
        let mut data = table(
            name,
            &serde_json::json!({"pools":[{"rolls":1,"entries":[{
                "type":"minecraft:item", "name":item, "modifier":[modifier]
            }]}]})
            .to_string(),
        );
        data.items.insert(
            item.into(),
            ItemFacts {
                max_stack: 64,
                enchantable: Some(1),
                ..Default::default()
            },
        );
        data.enchantments.push(Enchantment {
            name: "test:sharp".into(),
            supported: serde_json::json!(["test:probe"]),
            primary: None,
            exclusive: Value::Null,
            max_level: 1,
            weight: 1,
            min_cost: (0, 0),
            max_cost: (100, 0),
            slots: vec![],
            effects: Arc::new(Value::Null),
        });
        data
    }

    #[test]
    fn world_loot_selection_reads_and_retires_its_primary_snapshot() {
        let mut data = enchantable_probe(
            "primary_snapshot",
            "test:probe",
            serde_json::json!({"type":"minecraft:enchant_with_levels","levels":30}),
        );
        data.enchantments[0].supported = Value::Null;
        let roll = |data: &LootData| {
            data.roll("minecraft:test", &mut LegacyRandom::new(1), 0.0, None, None)[0]
                .enchantments
                .clone()
        };
        assert!(roll(&data).is_empty());
        data.primary_answers().install(HashMap::from([(
            "test:probe".into(),
            HashMap::from([("test:sharp".into(), true)]),
        )]));
        assert_eq!(roll(&data), [("test:sharp".into(), 1)]);
        // Retiring the world's answer restores the vanilla outcome.
        data.primary_answers().clear();
        assert!(roll(&data).is_empty());
    }

    #[test]
    fn world_random_enchantment_respects_support_only_when_compatibility_is_requested() {
        for (item, supported) in [("test:probe", true), ("minecraft:enchanted_book", false)] {
            for compatible in [true, false] {
                let data = enchantable_probe(
                    "support_snapshot",
                    item,
                    serde_json::json!({
                        "type":"minecraft:enchant_randomly", "only_compatible":compatible
                    }),
                );
                let roll = || {
                    data.roll("minecraft:test", &mut LegacyRandom::new(1), 0.0, None, None)[0]
                        .enchantments
                        .clone()
                };
                let answers = data.support_answers();
                for answer in [None, Some(false), Some(true), None] {
                    match answer {
                        Some(value) => answers.install(HashMap::from([(
                            item.into(),
                            HashMap::from([("test:sharp".into(), value)]),
                        )])),
                        None => answers.clear(),
                    }
                    if !compatible || answer.unwrap_or(supported) {
                        assert_eq!(roll(), [("test:sharp".into(), 1)]);
                    } else {
                        assert!(roll().is_empty(), "{item}, {answer:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn weight_totals_pool_and_enchantments() {
        for weights in [
            [0, 0, 0],
            [1, 2, 3],
            [7, 0, 11],
            // Exactly i32::MAX, with weights representable by loot's f32 calculation.
            [1_073_741_760, 1_073_741_760, 127],
            [i32::MAX; 3],
        ] {
            let entries: Vec<_> = weights.iter().enumerate().map(|(i,w)| serde_json::json!({"type":"minecraft:item", "name":format!("minecraft:item{i}"), "weight":w})).collect();
            let mut data = table(
                "weight_totals",
                &serde_json::json!({"pools":[{"rolls":1,"entries":entries}]}).to_string(),
            );
            data.enchantments = weights
                .iter()
                .enumerate()
                .map(|(i, &weight)| Enchantment {
                    name: format!("test:{i}"),
                    supported: Value::Null,
                    primary: None,
                    exclusive: Value::Null,
                    max_level: 1,
                    weight,
                    min_cost: (0, 0),
                    max_cost: (100, 0),
                    slots: vec![],
                    effects: Arc::new(Value::Null),
                })
                .collect();
            let total: i64 = weights.iter().map(|&w| i64::from(w)).sum();
            for seed in 0..64 {
                let mut expected = LegacyRandom::new(seed);
                let expected_pick = if total == 0 {
                    None
                } else {
                    let mut at = if total <= i64::from(i32::MAX) {
                        i64::from(expected.next_int_bound(total as i32).unwrap())
                    } else {
                        ((expected.next_long() as u64) % total as u64) as i64
                    };
                    weights.iter().position(|&w| {
                        at -= i64::from(w);
                        at < 0
                    })
                };
                let mut random = LegacyRandom::new(seed);
                assert_eq!(
                    weighted_enchantment(&data, &mut random, &[(0, 1), (1, 1), (2, 1)])
                        .map(|e| e.0),
                    expected_pick
                );
                assert_eq!(random.next_long(), expected.next_long());
                let mut random = LegacyRandom::new(seed);
                let drops = data.roll("minecraft:test", &mut random, 0.0, None, None);
                assert_eq!(
                    drops.first().map(|s| s.item.clone()),
                    expected_pick.map(|i| format!("minecraft:item{i}"))
                );
                let mut expected = LegacyRandom::new(seed);
                if total > 0 {
                    if total <= i64::from(i32::MAX) {
                        expected.next_int_bound(total as i32).unwrap();
                    } else {
                        expected.next_long();
                    }
                }
                assert_eq!(random.next_long(), expected.next_long());
            }
            assert!(weighted_enchantment(&data, &mut LegacyRandom::new(1), &[]).is_none());
        }
    }

    fn table(name: &str, json: &str) -> LootData {
        let root = std::env::temp_dir().join(format!("loot-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let dir = root.join("data/minecraft/loot_table");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("test.json"), json).unwrap();
        std::fs::write(root.join("items.json"), "{}").unwrap();
        let defaults = crate::item_defaults::read(&root).unwrap();
        let data = LootData::load(&root, &PackOverlay::NONE, &defaults).unwrap();
        let _ = std::fs::remove_dir_all(&root);
        data
    }

    #[test]
    fn a_direct_damage_predicate_tests_identity_not_entity_type() {
        let loot = table(
            "direct_damage",
            r#"{"pools":[{"rolls":1,"condition":{"type":"minecraft:damage_source_properties","predicate":{"is_direct":true}},"entries":[{"type":"minecraft:item","name":"minecraft:diamond"}]}]}"#,
        );
        let mut random = LegacyRandom::new(1);
        let entity = LootEntity::new("minecraft:zombie");
        for (source, direct, is_direct) in [
            (Some(entity.clone()), Some(entity.clone()), false),
            (Some(entity.clone()), Some(entity), true),
            (None, None, true),
        ] {
            let params = EntityLootParams {
                damage: Some(LootDamage {
                    kind: "minecraft:mob_attack".into(),
                    source,
                    direct,
                    is_direct,
                }),
                ..EntityLootParams::default()
            };
            assert_eq!(
                loot.roll_entity("minecraft:test", &mut random, &params)
                    .len(),
                usize::from(is_direct)
            );
        }
    }

    #[test]
    fn fishing_roll_can_advance_a_persistent_xoroshiro_sequence() {
        let data = table(
            "fishing_sequence",
            r#"{"pools":[{"rolls":{"type":"minecraft:uniform","min":1,"max":5},"entries":[{"type":"minecraft:item","name":"minecraft:cod"}]}]}"#,
        );
        let mut sequence = sunrise_core::random::XoroshiroRandom::from_state(123, 456);
        let mut expected = sequence.clone();
        for _ in 0..2 {
            let count = 1 + expected.next_int_bound(5).unwrap();
            assert_eq!(
                data.roll("minecraft:test", &mut sequence, 0.0, None, Some(true))
                    .len(),
                count as usize
            );
        }
        assert_eq!(sequence.next_long(), expected.next_long());
    }

    #[test]
    fn fishing_roll_splits_oversized_stacks() {
        let data = table(
            "fishing_split",
            r#"{"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:cod","modifier":[{"type":"minecraft:set_count","count":130}]}]}]}"#,
        );
        let mut random = LegacyRandom::new(1);
        let counts: Vec<_> = data
            .roll("minecraft:test", &mut random, 0.0, None, Some(true))
            .iter()
            .map(|stack| stack.count)
            .collect();
        assert_eq!(counts, [64, 64, 2]);
    }

    /// Programmatic inline tables bypass data-file validation: an unclaimed
    /// condition fails and an unclaimed function leaves the stack unchanged.
    #[test]
    fn unclaimed_kinds_fail_the_condition_and_leave_the_stack() {
        let data = table("unclaimed_inline", r#"{"pools":[]}"#);
        let condition: Value = serde_json::from_str(
            r#"{"pools":[{"rolls":1,"condition":{"type":"mymod:always_true"},
                "entries":[{"type":"minecraft:item","name":"minecraft:stone"}]}]}"#,
        )
        .unwrap();
        let mut random = sunrise_core::random::LegacyRandom::new(42);
        let items = data.roll_inline(&condition, &mut random);
        assert!(items.is_empty());

        let function: Value = serde_json::from_str(
            r#"{"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:stone"}],
                "modifier":[{"type":"mymod:duplicate","factor":2}]}]}"#,
        )
        .unwrap();
        let mut random = sunrise_core::random::LegacyRandom::new(42);
        let items = data.roll_inline(&function, &mut random);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].count, 1);
    }

    /// Neither a vanilla table nor an unregistered inline fixture consumes random.
    /// Data-file unknown types are refused before rolling; no replacement seed is drawn.
    #[test]
    fn unregistered_inline_types_draw_no_replacement_seed() {
        // A vanilla table: the random is untouched.
        let vanilla = table(
            "seed_vanilla",
            r#"{"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:stone"}]}]}"#,
        );
        let mut r1 = sunrise_core::random::LegacyRandom::new(100);
        let mut r2 = sunrise_core::random::LegacyRandom::new(100);
        let _ = vanilla.roll("minecraft:test", &mut r1, 0.0, None, None);
        let expected: Vec<_> = (0..5).map(|_| r2.next_long()).collect();
        let got: Vec<_> = (0..5).map(|_| r1.next_long()).collect();
        assert_eq!(got, expected, "vanilla table shifted the random");

        let modded: Value = serde_json::from_str(
            r#"{"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:stone"}],
                "modifier":[{"type":"lootmod:x"}]}]}"#,
        )
        .unwrap();
        let mut r3 = sunrise_core::random::LegacyRandom::new(100);
        let mut r4 = sunrise_core::random::LegacyRandom::new(100);
        let _ = vanilla.roll_inline(&modded, &mut r3);
        let after_mod: Vec<_> = (0..5).map(|_| r4.next_long()).collect();
        let after_run: Vec<_> = (0..5).map(|_| r3.next_long()).collect();
        assert_eq!(
            after_run, after_mod,
            "unregistered inline type consumed random"
        );

        // Same seed, same result.
        let mut r5 = sunrise_core::random::LegacyRandom::new(42);
        let a = vanilla.roll_inline(&modded, &mut r5);
        let mut r6 = sunrise_core::random::LegacyRandom::new(42);
        let b = vanilla.roll_inline(&modded, &mut r6);
        assert_eq!(a, b, "same seed, different result");
    }

    fn place(x: f64) -> LootPlace {
        LootPlace {
            origin: Some([x, 64.0, 0.5]),
            ..LootPlace::default()
        }
    }

    /// A roll sees the innermost place set around it; the outer one is back
    /// after the inner returns, and nothing after the outer, even when the
    /// roll panicked.
    #[test]
    fn a_place_holds_for_its_roll_only() {
        assert_eq!(current_native_loot_place(), None);
        with_native_loot_place(place(1.5), || {
            with_native_loot_place(place(2.5), || {
                assert_eq!(
                    current_native_loot_place().unwrap().origin,
                    Some([2.5, 64.0, 0.5])
                );
            });
            assert_eq!(
                current_native_loot_place().unwrap().origin,
                Some([1.5, 64.0, 0.5])
            );
        });
        assert_eq!(current_native_loot_place(), None);

        let panicked = std::panic::catch_unwind(|| {
            with_native_loot_place(place(3.5), || panic!("a roll failed"));
        });
        assert!(panicked.is_err());
        assert_eq!(current_native_loot_place(), None);
    }

    /// A place changes nothing a table rolls: the same items, and the random
    /// left where it was, with a mod's kind in the table or not.
    #[test]
    fn a_place_leaves_the_roll_as_it_was() {
        for (name, json) in [
            (
                "place_vanilla",
                r#"{"pools":[{"rolls":{"type":"minecraft:uniform","min":1,"max":4},
                    "entries":[{"type":"minecraft:item","name":"minecraft:stone"},
                               {"type":"minecraft:item","name":"minecraft:dirt"}]}]}"#,
            ),
            (
                "place_mod",
                r#"{"pools":[{"rolls":2,"entries":[{"type":"minecraft:item","name":"minecraft:stone"}],
                    "modifier":[{"type":"lootmod:x"}]}]}"#,
            ),
        ] {
            let data = table(name, r#"{"pools":[]}"#);
            let inline: Value = serde_json::from_str(json).unwrap();
            let mut plain = sunrise_core::random::LegacyRandom::new(7);
            let mut placed = sunrise_core::random::LegacyRandom::new(7);
            let without = data.roll_inline(&inline, &mut plain);
            let with =
                with_native_loot_place(place(0.5), || data.roll_inline(&inline, &mut placed));
            assert_eq!(with, without, "{name}");
            assert_eq!(placed.next_long(), plain.next_long(), "{name}");
        }
    }

    #[test]
    fn an_unknown_minecraft_function_is_skipped_in_programmatic_inline_tables() {
        let data = table("vanilla_inline", r#"{"pools":[]}"#);
        let inline: Value = serde_json::from_str(
            r#"{"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:stone"}],
                "modifier":[{"type":"minecraft:future_function"},{"type":"minecraft:set_count","count":5}]}]}"#,
        ).unwrap();
        let mut random = sunrise_core::random::LegacyRandom::new(42);
        let items = data.roll_inline(&inline, &mut random);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].count, 5);
    }
}

#[cfg(test)]
#[path = "recipe_result_tests.rs"]
mod recipe_result_tests;

/// A level that answers a location predicate's `biomes` with the loot data's own biome
/// tags, standing in for the game's level in tests; `None` rolls without an origin.
#[cfg(test)]
pub(crate) fn in_biome<T>(
    data: &LootData,
    biome: Option<&str>,
    roll: impl FnOnce(Option<LootLocation<'_>>) -> T,
) -> T {
    let level = |predicate: &Value, _: [f64; 3]| match &predicate["biomes"] {
        Value::Null => true,
        set => biome.is_some_and(|biome| {
            data.holder_set("worldgen/biome", set)
                .iter()
                .any(|b| b == biome)
        }),
    };
    roll(biome.map(|_| LootLocation {
        origin: [0.0; 3],
        level: &level,
    }))
}

#[cfg(test)]
mod location_check_biome_tests {
    use super::*;

    /// A table that drops one stone where `biomes` matches, read with a
    /// jungle biome tag of the game's own and `packs` over it.
    fn table(name: &str, biomes: &str, packs: &[(String, Vec<Vec<u8>>)]) -> LootData {
        let root = std::env::temp_dir().join(format!("loot-biomes-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let dir = root.join("data/minecraft/loot_table");
        fs::create_dir_all(&dir).unwrap();
        let json = format!(
            r#"{{"pools":[{{"rolls":1,"entries":[{{"type":"minecraft:item","name":"minecraft:stone",
                "condition":{{"type":"minecraft:location_check","predicate":{{"biomes":{biomes}}}}}}}]}}]}}"#
        );
        fs::write(dir.join("test.json"), json).unwrap();
        let tags = root.join("data/minecraft/tags/worldgen/biome");
        fs::create_dir_all(&tags).unwrap();
        fs::write(
            tags.join("is_jungle.json"),
            r#"{"values": ["minecraft:jungle", "minecraft:bamboo_jungle"]}"#,
        )
        .unwrap();
        fs::write(root.join("items.json"), "{}").unwrap();
        let defaults = crate::item_defaults::read(&root).unwrap();
        let data = LootData::load(&root, &PackOverlay::new(packs), &defaults).unwrap();
        let _ = fs::remove_dir_all(&root);
        data
    }

    fn drops(data: &LootData, biome: Option<&str>) -> bool {
        in_biome(data, biome, |location| {
            !data
                .roll(
                    "minecraft:test",
                    &mut LegacyRandom::new(1),
                    0.0,
                    location,
                    None,
                )
                .is_empty()
        })
    }

    /// `LocationPredicate.biomes` is a HolderSet: a `#tag` names the biomes
    /// of the tag, which used to fail everywhere.
    #[test]
    fn a_biome_tag_matches_its_biomes() {
        let data = table("tag", r##""#minecraft:is_jungle""##, &[]);
        assert!(drops(&data, Some("minecraft:jungle")));
        assert!(drops(&data, Some("minecraft:bamboo_jungle")));
        assert!(!drops(&data, Some("minecraft:desert")));
        // `LocationCheck.test`: no origin, no match.
        assert!(!drops(&data, None));
        // An unknown tag is empty.
        let data = table("unknown", r##""#minecraft:is_nothing""##, &[]);
        assert!(!drops(&data, Some("minecraft:jungle")));
    }

    /// A single id and a list of ids keep matching as before.
    #[test]
    fn an_id_and_a_list_of_ids_still_match() {
        let data = table("id", r#""minecraft:desert""#, &[]);
        assert!(drops(&data, Some("minecraft:desert")));
        assert!(!drops(&data, Some("minecraft:jungle")));
        let data = table(
            "list",
            r#"["minecraft:jungle", "minecraft:sparse_jungle"]"#,
            &[],
        );
        assert!(drops(&data, Some("minecraft:sparse_jungle")));
        assert!(!drops(&data, Some("minecraft:bamboo_jungle")));
    }

    /// The world's packs' biome tags join the game's own, as
    /// `TagLoader.loadTagsForExistingRegistries` binds them.
    #[test]
    fn a_pack_biome_tag_counts() {
        let packs = vec![
            (
                "tags/minecraft:worldgen/biome/is_jungle".to_owned(),
                vec![br#"{"values":["minecraft:plains"]}"#.to_vec()],
            ),
            (
                "tags/mypack:worldgen/biome/warm".to_owned(),
                vec![br##"{"values":["#minecraft:is_jungle","minecraft:desert"]}"##.to_vec()],
            ),
        ];
        let data = table("pack", r##""#minecraft:is_jungle""##, &packs);
        assert!(drops(&data, Some("minecraft:plains")));
        assert!(drops(&data, Some("minecraft:jungle")));
        let data = table("packown", r##""#mypack:warm""##, &packs);
        assert!(drops(&data, Some("minecraft:bamboo_jungle")));
        assert!(drops(&data, Some("minecraft:desert")));
        assert!(!drops(&data, Some("minecraft:savanna")));
    }
}

#[cfg(test)]
mod enchanted_level_tests {
    use super::*;
    use sunrise_core::random::LegacyRandom;

    fn table(name: &str, modifier: &str, condition: &str) -> LootData {
        let json = format!(
            r#"{{"pools":[{{"rolls":1,"entries":[{{"type":"minecraft:item","name":"minecraft:stone",
                "condition":{condition},"modifier":{modifier}}}]}}]}}"#
        );
        let root = std::env::temp_dir().join(format!("loot-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let dir = root.join("data/minecraft/loot_table");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("test.json"), json).unwrap();
        std::fs::write(root.join("items.json"), "{}").unwrap();
        let defaults = crate::item_defaults::read(&root).unwrap();
        let data = LootData::load(&root, &PackOverlay::NONE, &defaults).unwrap();
        let _ = std::fs::remove_dir_all(&root);
        data
    }

    const INCREASE: &str = r#"[{"type":"minecraft:enchanted_count_increase",
        "enchantment":"minecraft:looting","count":2.0}]"#;
    const BONUS: &str = r#"{"type":"minecraft:random_chance_with_enchanted_bonus",
        "enchantment":"minecraft:looting","unenchanted_chance":0.0,"enchanted_chance":1.0}"#;

    fn count(data: &LootData, level: i32) -> i32 {
        let mut heard = Vec::new();
        let items = data.roll_death_entity(
            "minecraft:test",
            &mut LegacyRandom::new(1),
            &EntityLootParams::default(),
            &mut |_, enchantment: &str, was| {
                heard.push((enchantment.to_owned(), was));
                level
            },
        );
        assert_eq!(heard, [("minecraft:looting".to_owned(), 0)]);
        items.iter().map(LootStack::get_count).sum()
    }

    /// `EnchantedEntityLootEvent`: both readers use the level the game
    /// answers, and one raised from 0 counts with no attacker at all.
    #[test]
    fn the_answered_level_drives_the_count_and_the_chance() {
        let increase = table("enchanted-increase", INCREASE, "null");
        assert_eq!(count(&increase, 0), 1);
        assert_eq!(count(&increase, 3), 7);
        let bonus = table("enchanted-bonus", "null", BONUS);
        assert_eq!(count(&bonus, 0), 0);
        assert_eq!(count(&bonus, 1), 1);
    }

    /// A mod may answer any level, and it counts as [`MAX_LOOT_LEVEL`]: the
    /// stack, which splits one stack at a time, stays small, and the square
    /// doesn't overflow. Below that, the level counts in full.
    #[test]
    fn a_huge_level_counts_as_the_most_a_table_reads() {
        let increase = table("enchanted-huge-increase", INCREASE, "null");
        assert_eq!(count(&increase, 1000), 2001);
        assert_eq!(count(&increase, i32::MAX), 1 + 2 * MAX_LOOT_LEVEL);
        let limited = r#"[{"type":"minecraft:enchanted_count_increase",
            "enchantment":"minecraft:looting","count":2.0,"limit":5}]"#;
        let limited = table("enchanted-huge-limited", limited, "null");
        assert_eq!(count(&limited, i32::MAX), 5);
        let squared = r#"{"type":"minecraft:random_chance_with_enchanted_bonus",
            "enchantment":"minecraft:looting","unenchanted_chance":0.0,
            "enchanted_chance":{"type":"minecraft:levels_squared","added":0.0}}"#;
        assert_eq!(
            count(&table("enchanted-huge-bonus", "null", squared), i32::MAX),
            1
        );
    }

    /// An answer of the level asked changes nothing about the roll, the
    /// random's state included.
    #[test]
    fn asking_leaves_the_roll_as_it_was() {
        let modifier = r#"[{"type":"minecraft:enchanted_count_increase",
            "enchantment":"minecraft:looting",
            "count":{"type":"minecraft:uniform","min":0.0,"max":1.0}},
            {"type":"minecraft:set_count","count":{"type":"minecraft:uniform","min":1.0,"max":9.0}}]"#;
        let condition = r#"{"type":"minecraft:random_chance_with_enchanted_bonus",
            "enchantment":"minecraft:looting","unenchanted_chance":1.0,"enchanted_chance":1.0}"#;
        let data = table("enchanted-same", modifier, condition);
        let params = EntityLootParams::default();
        let mut plain = LegacyRandom::new(5);
        let mut asked = LegacyRandom::new(5);
        let expected = data.roll_entity("minecraft:test", &mut plain, &params);
        let items =
            data.roll_death_entity("minecraft:test", &mut asked, &params, &mut |_, _, level| {
                level
            });
        assert_eq!(
            items.iter().map(|s| s.count).collect::<Vec<_>>(),
            expected.iter().map(|s| s.count).collect::<Vec<_>>()
        );
        assert_eq!(asked.next_long(), plain.next_long());
    }
}

impl LootData {
    /// `EntityPredicate.matches`: the existing pure matcher shared by loot contexts.
    pub fn entity_matches(&self, p: &Value, e: Option<&LootEntity>) -> bool {
        let Some(e) = e else { return false };
        let Some(parts) = p.as_object() else {
            return true;
        };
        let data = self;
        parts.iter().all(|(key, v)| match key.as_str() {
            "minecraft:entity_type" => match v.as_str() {
                Some(s) => match s.strip_prefix('#') {
                    Some(tag) => data.in_tag("entity_type", tag, &e.kind),
                    None => s == e.kind,
                },
                None => v
                    .as_array()
                    .is_some_and(|a| a.iter().any(|x| x.as_str() == Some(&e.kind))),
            },
            "minecraft:flags" => v.as_object().into_iter().flatten().all(|(flag, want)| {
                let want = want.as_bool().unwrap_or(false);
                match flag.as_str() {
                    "is_on_fire" => e.on_fire == want,
                    // EntityFlagsPredicate: only living entities have an age.
                    "is_baby" => !e.living || e.baby == want,
                    "is_fall_flying" => !e.living || !want,
                    _ => !want,
                }
            }),
            "minecraft:equipment" => {
                e.living
                    && v.as_object().into_iter().flatten().all(|(slot, item)| {
                        e.item(slot)
                            .is_some_and(|stack| self.item_matches(item, stack))
                    })
            }
            "minecraft:components" => v.as_object().into_iter().flatten().all(|(c, want)| match c
                .as_str()
            {
                "minecraft:sheep/color" => e
                    .sheep
                    .as_ref()
                    .is_some_and(|(color, _)| want.as_str() == Some(color)),
                "minecraft:frog/variant" => {
                    e.frog_variant.is_some() && want.as_str() == e.frog_variant.as_deref()
                }
                "minecraft:chicken/variant" => {
                    e.chicken_variant.is_some() && want.as_str() == e.chicken_variant.as_deref()
                }
                _ => false,
            }),
            "minecraft:type_specific/sheep" => e
                .sheep
                .as_ref()
                .is_some_and(|(_, sheared)| v["sheared"].as_bool().is_none_or(|w| w == *sheared)),
            "minecraft:type_specific/cube_mob" => {
                e.cube_size.is_some_and(|size| int_bounds(&v["size"], size))
            }
            // RaiderPredicate: no raid is running here.
            "minecraft:type_specific/raider" => e.captain.is_some_and(|captain| {
                !v["has_raid"].as_bool().unwrap_or(false)
                    && captain == v["is_captain"].as_bool().unwrap_or(false)
            }),
            "minecraft:vehicle" => self.entity_matches(v, e.vehicle.as_deref()),
            _ => false,
        })
    }
    fn item_matches(&self, p: &Value, stack: &LootStack) -> bool {
        item_predicates::matches(p, stack, |registry, tag, id| {
            self.contains(registry, tag, id)
        })
    }
}

#[cfg(test)]
mod custom_data_predicate_tests {
    use super::*;

    const PATTERNS: [(&str, &str); 10] = [
        ("white", r#""{h:1b}""#),
        ("orange", r#""{h:1}""#),
        ("magenta", r#""{nested:{k:7}}""#),
        ("light_blue", r#""{entries:[{k:2b}]}""#),
        ("yellow", r#""{entries:[{k:2b},{k:1b}]}""#),
        ("lime", r#""{entries:[]}""#),
        ("pink", r#""{wide:9007199254740993L}""#),
        ("gray", r#""{wide:9007199254740992L}""#),
        ("light_gray", r#""{}""#),
        ("cyan", r#"{"h":1}"#),
    ];

    /// One pool per pattern: its wool, given `data` by `set_components`,
    /// doubled by `filtered` when the pattern matches. The wools doubled.
    fn doubled(data: Option<&str>) -> Vec<&'static str> {
        doubled_component(data.map(|s| Value::String(s.to_owned())))
    }

    fn doubled_component(data: Option<Value>) -> Vec<&'static str> {
        let set = data.as_ref().map_or(String::new(), |d| {
            let d = serde_json::to_string(d).unwrap();
            format!(r#"{{"type":"minecraft:set_components","components":{{"minecraft:custom_data":{d}}}}},"#)
        });
        let pools: Vec<String> = PATTERNS
            .iter()
            .map(|(wool, pattern)| {
                format!(
                    r#"{{"rolls":1,"entries":[{{"type":"minecraft:item","name":"minecraft:{wool}_wool","modifier":[{set}{{"type":"minecraft:filtered","item_filter":{{"items":"minecraft:{wool}_wool","predicates":{{"minecraft:custom_data":{pattern}}}}},"on_pass":{{"type":"minecraft:set_count","count":2}}}}]}}]}}"#
                )
            })
            .collect();
        // One directory per call: tests run in parallel, and two payloads of the same length shared one.
        static CALLS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let root = std::env::temp_dir().join(format!(
            "loot-custom-data-{}-{}",
            std::process::id(),
            CALLS.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&root);
        let dir = root.join("data/minecraft/loot_table");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("test.json"),
            format!(r#"{{"pools":[{}]}}"#, pools.join(",")),
        )
        .unwrap();
        std::fs::write(root.join("items.json"), "{}").unwrap();
        let loot = LootData::load(
            &root,
            &PackOverlay::NONE,
            &crate::item_defaults::read(&root).unwrap(),
        )
        .unwrap();
        let _ = std::fs::remove_dir_all(&root);
        let drops = loot.roll("minecraft:test", &mut LegacyRandom::new(1), 0.0, None, None);
        assert_eq!(drops.len(), PATTERNS.len());
        PATTERNS
            .iter()
            .zip(&drops)
            .filter(|(_, stack)| stack.count == 2)
            .map(|((wool, _), _)| *wool)
            .collect()
    }

    /// What vanilla 26.3 doubles for the same tables (an entity table rolled
    /// by `loot give @s kill`, VanillaCommandExecOracle, #12196): a typed NBT
    /// subset (`NbtUtils.compareNbt`), lists matched element by element, no
    /// custom data read as `{}`, and a JSON pattern's whole numbers as bytes.
    #[test]
    fn object_custom_data_keeps_json_ops_numeric_typing() {
        // JsonOps→NbtOps narrows 1 to Byte, unchanged from json_to_tag.
        // The int-only orange predicate must not match this object.
        assert_eq!(
            doubled_component(Some(serde_json::json!({"h": 1}))),
            ["white", "light_gray", "cyan"]
        );
    }

    #[test]
    fn data_file_custom_data_snbt_matches_a_nonempty_predicate() {
        // doubled writes and loads a real loot-table data file, including
        // set_components followed by filtered, rather than calling the matcher.
        assert_eq!(doubled(Some("{nested:{k:7}}")), ["magenta", "light_gray"]);
    }

    #[test]
    fn filtered_matches_custom_data_as_vanilla() {
        let rich = r#"{h:1b,nested:{k:7,extra:9},entries:[{k:1b,extra:2b},{k:2b}],wide:9007199254740993L,spare:"keep"}"#;
        assert_eq!(
            doubled(Some(rich)),
            [
                "white",
                "magenta",
                "light_blue",
                "yellow",
                "pink",
                "light_gray",
                "cyan"
            ]
        );
        assert_eq!(doubled(Some("{h:2b}")), ["light_gray"]);
        assert_eq!(doubled(Some("{h:1}")), ["orange", "light_gray"]);
        assert_eq!(doubled(Some("{entries:[]}")), ["lime", "light_gray"]);
        assert_eq!(doubled(None), ["light_gray"]);
    }
}

#[cfg(test)]
#[path = "loot_fill_tests.rs"]
mod fill_tests;
