//! Advancements: the tree loaded from `data/*/advancement`, the player's
//! progress (`PlayerAdvancements`) and the predicates criteria test
//! (`EntityPredicate`, `ItemPredicate`, `LocationPredicate`, the loot
//! conditions advancements use).
mod data;
mod state_ranges;
mod triggers;
#[cfg(test)]
pub(crate) use data::NoSources;
#[cfg(test)]
use data::parse;
use data::{PredicateSource, parse_with};
pub use triggers::is_builtin_trigger;

use crate::fast_hash::FxHashMap;
use indexmap::IndexMap;
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, Weak},
};
use sunrise_world::lazy_json::LazyJson;
use sunrise_world::loot::bind::{GenerationSources, LootGeneration};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Frame {
    Task,
    Goal,
    Challenge,
}
#[derive(Clone, Debug)]
pub struct Display {
    /// `DisplayInfo.icon`, an `ItemStackTemplate`: the item with its count and components.
    pub icon: crate::items::ItemStack,
    pub title: Value,
    pub description: Value,
    pub frame: Frame,
    pub background: Option<String>,
    pub show_toast: bool,
    pub announce: bool,
    pub hidden: bool,
}
/// A `LootItemCondition.CODEC` predicate bound at advancement load. Named
/// holders share their bound node throughout a load, as with `Holder.Reference`.
#[derive(Clone)]
pub struct BoundCondition(Arc<BoundConditionNode>);

#[derive(Debug)]
enum BoundConditionKind {
    Inverted,
    AllOf,
    AnyOf,
    Leaf {
        kind: String,
        data: Value,
    },
    /// Vanilla or mod-registered loot condition bound inline against the data generation and tested via K-P1.
    Loot(Arc<LootLeaf>),
}

/// One loot condition bound inline at advancement load: its generation and its root predicate.
pub struct LootLeaf {
    node: sunrise_world::loot::bind::InlineNode,
    id: sunrise_world::loot::tree::ConditionId,
}

impl LootLeaf {
    /// `None` unless the node was bound with `InlineKind::Condition`.
    pub fn new(node: sunrise_world::loot::bind::InlineNode) -> Option<Self> {
        match node.root {
            sunrise_world::loot::bind::InlineRoot::Condition(id) => Some(Self { node, id }),
            _ => None,
        }
    }

    fn test<I: sunrise_world::loot::access::LootItems>(
        &self,
        cx: &mut sunrise_world::loot::access::LootCx<'_, '_, I>,
    ) -> Result<bool, sunrise_world::loot::access::LootError> {
        sunrise_world::loot::conditions::test_condition(
            &self.node.generation,
            self.id,
            cx,
            &mut sunrise_world::loot::visit::VisitStack::default(),
        )
    }
}

impl std::fmt::Debug for LootLeaf {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("LootLeaf").field(&self.id).finish()
    }
}

struct BoundConditionNode {
    kind: BoundConditionKind,
    terms: Vec<BoundCondition>,
    looking_at: bool,
    nbt: bool,
    facts: FactsAsked,
}

impl std::fmt::Debug for BoundCondition {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BoundCondition")
            .field("kind", &self.0.kind)
            .field("term_count", &self.0.terms.len())
            .finish()
    }
}

impl Drop for BoundConditionNode {
    fn drop(&mut self) {
        // Dropping the last owner of a chain must be as stack-safe as binding it.
        let mut pending = std::mem::take(&mut self.terms);
        while let Some(term) = pending.pop() {
            if let Some(mut node) = Arc::into_inner(term.0) {
                pending.append(&mut node.terms);
            }
        }
    }
}

impl BoundCondition {
    fn new(kind: BoundConditionKind, terms: Vec<Self>) -> Self {
        let (mut looking_at, mut nbt, mut facts) = match &kind {
            BoundConditionKind::Leaf { data, .. } => (
                has_json_key(data, &["looking_at"]),
                has_json_key(data, &["nbt", "minecraft:nbt"]),
                facts_asked_in(data),
            ),
            _ => (false, false, FactsAsked::default()),
        };
        for term in &terms {
            looking_at |= term.0.looking_at;
            nbt |= term.0.nbt;
            facts = facts.or(term.0.facts);
        }
        Self(Arc::new(BoundConditionNode {
            kind,
            terms,
            looking_at,
            nbt,
            facts,
        }))
    }

    /// `AllOfCondition`, `AnyOfCondition` and `InvertedLootItemCondition`:
    /// evaluate in list order and stop as soon as the current group has an answer.
    pub fn test<I: sunrise_world::loot::access::LootItems>(
        &self,
        ctx: &Entities,
        w: &dyn World,
        cx: &mut sunrise_world::loot::access::LootCx<'_, '_, I>,
    ) -> Result<bool, sunrise_world::loot::access::LootError> {
        enum Resume<'a> {
            Invert,
            Group {
                all: bool,
                rest: std::slice::Iter<'a, BoundCondition>,
            },
        }
        let mut stack = Vec::new();
        let mut node = self.0.as_ref();
        loop {
            let mut result = match &node.kind {
                BoundConditionKind::Leaf { kind, data } => condition_leaf_typed(kind, data, ctx, w),
                BoundConditionKind::Loot(leaf) => leaf.test(cx)?,
                BoundConditionKind::Inverted => {
                    stack.push(Resume::Invert);
                    node = &node.terms[0].0;
                    continue;
                }
                BoundConditionKind::AllOf | BoundConditionKind::AnyOf => {
                    let all = matches!(&node.kind, BoundConditionKind::AllOf);
                    let mut rest = node.terms.iter();
                    if let Some(next) = rest.next() {
                        stack.push(Resume::Group { all, rest });
                        node = &next.0;
                        continue;
                    }
                    all
                }
            };
            loop {
                match stack.last_mut() {
                    None => return Ok(result),
                    Some(Resume::Invert) => result = !result,
                    Some(Resume::Group { all, rest }) => {
                        if *all == result
                            && let Some(next) = rest.next()
                        {
                            node = &next.0;
                            break;
                        }
                    }
                }
                stack.pop();
            }
        }
    }
}

fn has_json_key(v: &Value, keys: &[&str]) -> bool {
    let mut pending = vec![v];
    while let Some(value) = pending.pop() {
        match value {
            Value::Object(map) => {
                if keys.iter().any(|&key| map.contains_key(key)) {
                    return true;
                }
                pending.extend(map.values());
            }
            Value::Array(list) => pending.extend(list),
            _ => {}
        }
    }
    false
}

#[derive(Clone, Debug)]
pub struct Criterion {
    pub name: String,
    pub trigger: String,
    /// Custom trigger conditions bind at load for the borrowed native matcher.
    /// Built-in criteria parse lazily: most recipe criteria are never tested.
    pub conditions: LazyJson,
    /// The engine-owned `SimpleInstance.player` predicate decoded and bound at
    /// load for custom triggers (`LootItemCondition.CODEC`).
    pub player: Option<BoundCondition>,
}
#[derive(Clone, Debug, Default)]
pub struct Rewards {
    pub recipes: Vec<String>,
    pub experience: i32,
    pub loot: Vec<String>,
    pub function: Option<String>,
}
#[derive(Clone, Debug)]
pub struct Advancement {
    pub id: String,
    pub parent: Option<String>,
    pub display: Option<Display>,
    pub criteria: Vec<Criterion>,
    pub requirements: Vec<Vec<String>>,
    pub rewards: Rewards,
}
/// Every advancement, indexed by id and by trigger.
#[derive(Default)]
pub struct Tree {
    pub list: Vec<Advancement>,
    /// The files `Advancement.CODEC` refuses, as `advancement <id>: <reason>`. Any entry
    /// fails the load (`RegistryDataLoader.logErrors`).
    pub refused: Vec<String>,
    pub by_id: BTreeMap<String, usize>, // LOOKUP
    /// trigger id -> (advancement index, criterion index).
    pub by_trigger: FxHashMap<String, Vec<(usize, usize)>>, // LOOKUP
    /// `recipe_unlocked` criteria by the recipe they name (`index_recipes`);
    /// those naming none, a list or a `#tag` (`HolderSet<Recipe>`) in `recipes_any`.
    by_recipe: FxHashMap<String, Vec<(usize, usize)>>, // LOOKUP
    recipes_any: Vec<(usize, usize)>,
    /// The triggers with a criterion that may test what the player looks at
    /// (`index_looking_at`).
    looking_at_triggers: BTreeSet<String>, // LOOKUP
    /// The triggers with a criterion that may test an entity's `nbt`
    /// (`index_nbt`).
    nbt_triggers: BTreeSet<String>, // LOOKUP
    /// What the criteria of each trigger may ask of the player's level,
    /// statistics, advancements and recipes (`index_player_facts`).
    player_fact_triggers: FxHashMap<String, FactsAsked>, // LOOKUP
}
/// Which of `PlayerPredicate`'s level, `stats`, `advancements` and `recipes`
/// a trigger's criteria may test: only those are filled in its player view.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FactsAsked {
    pub level: bool,
    pub stats: bool,
    pub advancements: bool,
    pub recipes: bool,
}
impl FactsAsked {
    pub const ALL: Self = Self {
        level: true,
        stats: true,
        advancements: true,
        recipes: true,
    };
    /// Asked by either.
    pub fn or(self, other: Self) -> Self {
        Self {
            level: self.level || other.level,
            stats: self.stats || other.stats,
            advancements: self.advancements || other.advancements,
            recipes: self.recipes || other.recipes,
        }
    }
}
/// What `v` (a predicate, a list of conditions or an item modifier) may ask
/// of the player's level, statistics, advancements and recipes: the fields
/// of its player predicates, and all four for a `minecraft:reference` to a
/// predicate file. Walked without reading anything else, for the commands
/// that test a predicate on the player.
pub fn facts_asked_in(v: &Value) -> FactsAsked {
    let mut asked = FactsAsked::default();
    let mut todo = vec![v];
    while let Some(v) = todo.pop() {
        match v {
            Value::Array(list) => todo.extend(list),
            Value::Object(o) => {
                // A predicate file, or (`function`) an item modifier file.
                let kind =
                    (o.get("condition").or_else(|| o.get("type"))).or_else(|| o.get("function"));
                if kind
                    .and_then(Value::as_str)
                    .is_some_and(|k| full(k) == "minecraft:reference")
                {
                    return FactsAsked::ALL;
                }
                for (key, value) in o {
                    if full(key) == "minecraft:type_specific/player"
                        && let Some(p) = value.as_object()
                    {
                        asked = asked.or(FactsAsked {
                            level: p.contains_key("level"),
                            stats: p.contains_key("stats"),
                            advancements: p.contains_key("advancements"),
                            recipes: p.contains_key("recipes"),
                        });
                    }
                    todo.push(value);
                }
            }
            _ => {}
        }
    }
    asked
}
/// Whether a predicate, a list of conditions or an item modifier may read an
/// entity's scores: it holds an `entity_scores` leaf, or a `minecraft:reference`
/// to a predicate file that may.
pub fn asks_scores(v: &Value) -> bool {
    let mut todo = vec![v];
    while let Some(v) = todo.pop() {
        match v {
            Value::Array(list) => todo.extend(list),
            Value::Object(o) => {
                let kind = (o.get("condition").or_else(|| o.get("type")))
                    .or_else(|| o.get("function"))
                    .and_then(Value::as_str);
                if kind.is_some_and(|k| {
                    matches!(&*full(k), "minecraft:entity_scores" | "minecraft:reference")
                }) {
                    return true;
                }
                todo.extend(o.values());
            }
            _ => {}
        }
    }
    false
}
fn frame(v: &Value) -> Frame {
    match v.as_str() {
        Some("goal") => Frame::Goal,
        Some("challenge") => Frame::Challenge,
        _ => Frame::Task,
    }
}
impl Tree {
    /// [`Tree::load`], shared while anyone holds it: a server's advancement
    /// packets (`ServerAdvancements`) and its game's criteria read the same
    /// files, and each kept its own copy (7 MB). A world whose data packs bring
    /// advancements gets its own tree ([`Tree::load_with`]).
    pub fn shared(
        data: &Path,
        overlay: &sunrise_world::loot::PackOverlay,
        generation: Arc<LootGeneration>,
        sources: &dyn GenerationSources,
    ) -> Arc<Tree> {
        if overlay.kind("advancement").next().is_some()
            || overlay.kind("predicate").next().is_some()
        {
            return Arc::new(Tree::load_with(data, overlay, generation, sources));
        }
        type TreeKey = (
            PathBuf,
            sunrise_world::conditions::LoadConditions,
            Arc<LootGeneration>,
        );
        static TREES: Mutex<Vec<(TreeKey, Weak<Tree>)>> = Mutex::new(Vec::new());
        // Held while loading: a second reader waits for the first one's tree.
        let mut trees = TREES.lock().unwrap_or_else(|e| e.into_inner());
        trees.retain(|(_, tree)| tree.strong_count() > 0);
        if let Some(tree) = trees
            .iter()
            .find(|((path, conditions, bound), _)| {
                path == data && conditions == overlay.conditions && Arc::ptr_eq(bound, &generation)
            })
            .and_then(|(_, tree)| tree.upgrade())
        {
            return tree;
        }
        let key = (
            data.to_path_buf(),
            overlay.conditions.clone(),
            Arc::clone(&generation),
        );
        let tree = Arc::new(Tree::load_with(data, overlay, generation, sources));
        trees.push((key, Arc::downgrade(&tree)));
        tree
    }
    /// Loads `<data>/<namespace>/advancement/**/*.json`, binding predicates against `generation`.
    pub fn load(
        data: &Path,
        generation: Arc<LootGeneration>,
        sources: &dyn GenerationSources,
    ) -> Tree {
        Self::load_with(
            data,
            &sunrise_world::loot::PackOverlay::NONE,
            generation,
            sources,
        )
    }
    /// The tree with a world's data packs' advancement files over the game's
    /// own: the top pack's file for each id replaces it.
    pub fn load_with(
        data: &Path,
        overlay: &sunrise_world::loot::PackOverlay,
        generation: Arc<LootGeneration>,
        sources: &dyn GenerationSources,
    ) -> Tree {
        let source = PredicateSource::from_disk(data, overlay, generation, sources);
        Self::load_inner(data, overlay, source)
    }
    /// Load advancements and bind custom criteria's `player` predicates against
    /// the active datapack predicate registry (`LootData::predicates`).
    pub fn load_with_predicates(
        data: &Path,
        overlay: &sunrise_world::loot::PackOverlay,
        predicates: &HashMap<String, Value>,
        generation: Arc<LootGeneration>,
        sources: &dyn GenerationSources,
    ) -> Tree {
        let source = PredicateSource::from_predicates(predicates, generation, sources);
        Self::load_inner(data, overlay, source)
    }
    fn load_inner(
        data: &Path,
        overlay: &sunrise_world::loot::PackOverlay<'_>,
        mut source: PredicateSource<'_, '_>,
    ) -> Tree {
        let mut tree = Tree::default();
        let Ok(namespaces) = std::fs::read_dir(data) else {
            return tree;
        };
        // One JSON per id, the packs' over the game's own. Through `json_folder`: from
        // the prepared data file, and read once while a load holds the folder.
        let mut json: BTreeMap<String, Value> = BTreeMap::new(); // ORDER: SimpleJsonResourceReloadListener.prepare (HashMap)
        for ns in namespaces.flatten() {
            let Ok(folder) = sunrise_world::json_folder::read(&ns.path().join("advancement"))
            else {
                continue;
            };
            let ns = ns.file_name().to_string_lossy().into_owned();
            for file in &folder.files {
                if sunrise_world::json_folder::valid_resource_path(&ns, &file.name) {
                    let id = format!("{ns}:{}", file.name);
                    match serde_json::from_slice::<Value>(file.bytes().unwrap_or_default()) {
                        Ok(v) => {
                            json.insert(id, v);
                        }
                        Err(e) => {
                            json.remove(&id);
                            tree.refused.push(format!("advancement {id}: {e}"));
                        }
                    }
                }
            }
        }
        for (id, files) in overlay.kind("advancement") {
            match serde_json::from_slice::<Value>(sunrise_world::loot::PackOverlay::top(files)) {
                Ok(v) => {
                    json.insert(id.to_owned(), v);
                }
                Err(e) => {
                    json.remove(id);
                    tree.refused.push(format!("advancement {id}: {e}"));
                }
            }
        }
        for (id, v) in json {
            if !overlay.conditions.allows_id(&v, "advancement", &id) {
                continue;
            }
            match parse_with(&id, &v, &mut source) {
                Err(error) => tree.refused.push(format!("advancement {id}: {error}")),
                Ok(a) => {
                    let index = tree.list.len();
                    // ORDER-FREE: Vec, not hash order
                    for (ci, c) in a.criteria.iter().enumerate() {
                        tree.by_trigger
                            .entry(c.trigger.clone())
                            .or_default()
                            .push((index, ci));
                    }
                    tree.by_id.insert(id, index);
                    tree.list.push(a);
                }
            }
        }
        tree.index_recipes();
        tree.index_looking_at();
        tree.index_nbt();
        tree.index_player_facts();
        tree
    }
    /// The advancements that name a `#tag` of `loot_table` or `recipe` ids (a reward's `loot`,
    /// `recipe_unlocked`/`recipe_crafted`'s `recipes`, `player_generates_container_loot`'s
    /// `loot_tables`) that `bound(registry, full tag id)` denies. `HolderSetCodec.lookupTag`
    /// fails an advancement with such a tag ("Missing tag"), like any other refused one.
    pub fn unbound_tags(&self, bound: impl Fn(&str, &str) -> bool) -> Vec<String> {
        let mut refused = Vec::new();
        let mut check = |advancement: &str, registry: &str, entry: Option<&str>| {
            if let Some(tag) = entry.and_then(|s| s.strip_prefix('#'))
                && !bound(registry, &full(tag))
            {
                refused.push(format!(
                    "advancement {advancement}: Missing tag: '{}' in '{registry}'",
                    full(tag)
                ));
            }
        };
        for a in &self.list {
            for entry in &a.rewards.loot {
                check(&a.id, "loot_table", Some(entry));
            }
            // ORDER-FREE: Vec, not hash order
            for c in &a.criteria {
                let (registry, key) = match c.trigger.as_str() {
                    "minecraft:recipe_unlocked" | "minecraft:recipe_crafted" => {
                        ("recipe", "recipes")
                    }
                    "minecraft:player_generates_container_loot" => ("loot_table", "loot_tables"),
                    _ => continue,
                };
                check(&a.id, registry, c.conditions.read()[key].as_str());
            }
        }
        refused
    }
    /// Index the `recipe_unlocked` criteria by recipe: a grant that unlocks
    /// twenty recipes tested every one of the ~1,300 recipe advancements'
    /// criteria for each (several ms in one tick).
    pub fn index_recipes(&mut self) {
        self.by_recipe.clear();
        self.recipes_any.clear();
        for &(ai, ci) in self
            .by_trigger
            .get("minecraft:recipe_unlocked")
            .into_iter()
            .flatten()
        {
            // `read`: the index alone keeps none of the criteria read.
            match self.list[ai].criteria[ci].conditions.read()["recipes"].as_str() {
                Some(r) if !r.starts_with('#') => self
                    .by_recipe
                    .entry(full(r).into_owned())
                    .or_default()
                    .push((ai, ci)),
                _ => self.recipes_any.push((ai, ci)),
            }
        }
    }
    /// Index the triggers whose criteria name `looking_at`, or a
    /// `minecraft:reference` to a predicate file that might: the text is
    /// searched, nothing is read.
    pub fn index_looking_at(&mut self) {
        let reference = ["\"minecraft:reference\"", "\"reference\""];
        self.looking_at_triggers = (self.list.iter().flat_map(|a| &a.criteria))
            .filter(|c| {
                let json = c.conditions.json();
                json.contains("\"looking_at\"")
                    || reference.iter().any(|r| json.contains(r))
                    || c.player.as_ref().is_some_and(|p| p.0.looking_at)
            })
            .map(|c| c.trigger.clone())
            .collect();
    }
    /// Whether a criterion of `trigger` may test what the player looks at.
    pub fn may_look(&self, trigger: &str) -> bool {
        self.looking_at_triggers.contains(trigger)
    }
    /// Index the triggers whose criteria name `nbt`, or a
    /// `minecraft:reference` to a predicate file that might: the text is
    /// searched, nothing is read.
    pub fn index_nbt(&mut self) {
        let keys = [
            "\"nbt\"",
            "\"minecraft:nbt\"",
            "\"minecraft:reference\"",
            "\"reference\"",
        ];
        self.nbt_triggers = (self.list.iter().flat_map(|a| &a.criteria))
            .filter(|c| {
                let json = c.conditions.json();
                keys.iter().any(|k| json.contains(k)) || c.player.as_ref().is_some_and(|p| p.0.nbt)
            })
            .map(|c| c.trigger.clone())
            .collect();
    }
    /// Whether a criterion of `trigger` may test an entity's `nbt`.
    pub fn may_test_nbt(&self, trigger: &str) -> bool {
        self.nbt_triggers.contains(trigger)
    }
    /// Whether any criterion may test an entity's `nbt`.
    pub fn tests_nbt(&self) -> bool {
        !self.nbt_triggers.is_empty()
    }
    /// Index what each trigger's criteria may ask of the player's level,
    /// statistics, advancements and recipes: a player predicate naming the
    /// field, or a `minecraft:reference` to a predicate file that might (all
    /// four). The text is searched, nothing is read.
    pub fn index_player_facts(&mut self) {
        let reference = ["\"minecraft:reference\"", "\"reference\""];
        let mut out: FxHashMap<String, FactsAsked> = FxHashMap::default(); // LOOKUP
        // ORDER-FREE: or-fold into keyed map
        for c in self.list.iter().flat_map(|a| &a.criteria) {
            let json = c.conditions.json();
            let mut asked = if reference.iter().any(|r| json.contains(r)) {
                FactsAsked::ALL
            } else if json.contains("type_specific/player") {
                FactsAsked {
                    level: json.contains("\"level\""),
                    stats: json.contains("\"stats\""),
                    advancements: json.contains("\"advancements\""),
                    recipes: json.contains("\"recipes\""),
                }
            } else {
                FactsAsked::default()
            };
            if let Some(player) = &c.player {
                asked = asked.or(player.0.facts);
            }
            if asked == FactsAsked::default() {
                continue;
            }
            let e = out.entry(c.trigger.clone()).or_default();
            *e = e.or(asked);
        }
        self.player_fact_triggers = out;
    }
    /// What a criterion of `trigger` may ask of the player's level,
    /// statistics, advancements and recipes.
    pub fn player_facts_asked(&self, trigger: &str) -> FactsAsked {
        self.player_fact_triggers
            .get(trigger)
            .copied()
            .unwrap_or_default()
    }
    /// The `recipe_unlocked` criteria that could pass for `recipe`, in tree
    /// order (the others name another recipe).
    pub fn recipe_criteria(&self, recipe: &str) -> Vec<(usize, usize)> {
        let mut out = self.recipes_any.clone();
        out.extend(self.by_recipe.get(recipe).into_iter().flatten());
        out.sort_unstable();
        out
    }
    pub fn find_id(&self, id: &str) -> Option<usize> {
        self.by_id.get(id).copied().or_else(|| {
            if let Some(rest) = id.strip_prefix("minecraft:") {
                self.by_id.get(rest).copied()
            } else {
                self.by_id.get(full(id).as_ref()).copied()
            }
        })
    }
    pub fn get(&self, id: &str) -> Option<&Advancement> {
        self.find_id(id).map(|i| &self.list[i])
    }
}

/// The `inventory_changed` criteria by the items they need. A criterion whose
/// item predicates include one limited to some items (an id, a `#tag`, a
/// list) can only pass with one of those in the inventory, so an inventory
/// change tests only the criteria of the items it holds, plus those that
/// need no particular item. The same answers as testing them all: the ~1,300
/// recipe advancements each have one, and testing every one of them cost a
/// player 1–4 ms on every tick its inventory changed.
#[derive(Default)]
pub struct InventoryIndex {
    by_item: FxHashMap<String, Vec<(usize, usize)>>, // LOOKUP
    any: Vec<(usize, usize)>,
}
impl InventoryIndex {
    /// `tag` gives a `#tag`'s item ids (none for a tag that doesn't exist,
    /// which matches nothing).
    pub fn build<'t>(tree: &Tree, tag: impl Fn(&str) -> Vec<&'t str>) -> Self {
        fn ids<'t>(v: &Value, tag: &impl Fn(&str) -> Vec<&'t str>, out: &mut Vec<String>) {
            match v {
                Value::String(s) => match s.strip_prefix('#') {
                    Some(t) => out.extend(tag(&full(t)).into_iter().map(str::to_owned)),
                    None => out.push(full(s).into_owned()),
                },
                Value::Array(a) => a.iter().for_each(|x| ids(x, tag, out)),
                _ => {}
            }
        }
        let mut index = Self::default();
        let Some(list) = tree.by_trigger.get("minecraft:inventory_changed") else {
            return index;
        };
        for &(ai, ci) in list {
            let conditions = tree.list[ai].criteria[ci].conditions.read();
            let items = &conditions["items"];
            // `id_matches`: only a string or a list limits the items.
            let limited = items.as_array().and_then(|a| {
                a.iter()
                    .map(|p| &p["items"])
                    .find(|v| v.is_string() || v.is_array())
            });
            match limited {
                Some(v) => {
                    let mut out = Vec::new();
                    ids(v, &tag, &mut out);
                    out.sort();
                    out.dedup();
                    // ORDER-FREE: Vec, sorted and deduped above
                    for id in out {
                        index.by_item.entry(id).or_default().push((ai, ci));
                    }
                }
                None => index.any.push((ai, ci)),
            }
        }
        index
    }
    /// The criteria an inventory holding these item ids could pass, in
    /// tree order.
    pub fn candidates<'a>(&self, held: impl IntoIterator<Item = &'a str>) -> Vec<(usize, usize)> {
        let mut out = self.any.clone();
        for id in held {
            if let Some(list) = self.by_item.get(id) {
                out.extend_from_slice(list);
            }
        }
        out.sort_unstable();
        out.dedup();
        out
    }
}

/// `CriterionProgress`'s date as saved, "yyyy-MM-dd HH:mm:ss Z", in UTC.
pub fn date_text(unix_secs: i64) -> String {
    let days = unix_secs.div_euclid(86400);
    let rem = unix_secs.rem_euclid(86400);
    // Civil from days (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!(
        "{y:04}-{m:02}-{d:02} {:02}:{:02}:{:02} +0000",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

/// A saved date back to milliseconds since the epoch (the network form of
/// `CriterionProgress`), the zone offset applied.
pub fn date_millis(text: &str) -> Option<i64> {
    let (date, rest) = text.trim().split_once(' ')?;
    let (time, zone) = rest.split_once(' ').unwrap_or((rest, "+0000"));
    let mut d = date.split('-').map(|v| v.parse::<i64>().ok());
    let (y, m, day) = (d.next()??, d.next()??, d.next()??);
    let mut t = time.split(':').map(|v| v.parse::<i64>().ok());
    let (h, min, sec) = (t.next()??, t.next()??, t.next()??);
    let sign = if zone.starts_with('-') { -1 } else { 1 };
    let zone = zone.trim_start_matches(['+', '-']);
    let offset =
        zone.get(0..2)?.parse::<i64>().ok()? * 3600 + zone.get(2..4)?.parse::<i64>().ok()? * 60;
    // Days from civil (Howard Hinnant's algorithm).
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some((days * 86400 + h * 3600 + min * 60 + sec - sign * offset) * 1000)
}

/// The player's progress: advancement -> criterion -> obtained date.
#[derive(Default, Clone)]
pub struct Progress {
    pub criteria: BTreeMap<String, BTreeMap<String, String>>, // ORDER: PlayerAdvancements.progress (LinkedHashMap)
    /// For packet progress, the requirements in force when the progress arrived.
    remote_requirements: BTreeMap<String, Vec<Vec<String>>>, // LOOKUP
}
impl Progress {
    pub fn has(&self, adv: &str, criterion: &str) -> bool {
        self.criteria
            .get(adv)
            .is_some_and(|m| m.contains_key(criterion))
    }
    /// `AdvancementProgress.isDone`.
    pub fn done(&self, a: &Advancement) -> bool {
        !a.requirements.is_empty()
            && a.requirements
                .iter()
                .all(|group| group.iter().any(|c| self.has(&a.id, c)))
    }
    /// Completed requirement groups and their count (the screen's tooltip).
    pub fn counts(&self, a: &Advancement) -> (usize, usize) {
        self.counts_for(&a.id, &a.requirements)
    }
    /// `AdvancementProgress.update`: bind the received progress to these
    /// requirements, dropping criterion names that are not in them.
    pub fn set_remote(&mut self, a: &Advancement, obtained: impl IntoIterator<Item = String>) {
        let obtained = obtained
            .into_iter()
            .filter(|name| a.criteria.iter().any(|c| &c.name == name)) // ORDER-FREE: any(), Vec
            .map(|name| (name, String::new()))
            .collect();
        self.criteria.insert(a.id.clone(), obtained);
        self.remote_requirements
            .insert(a.id.clone(), a.requirements.clone());
    }
    /// `AdvancementProgress.getPercent` / `getProgressText`: a widget without
    /// received progress, or without criteria in it, has no progress to show.
    pub fn remote_counts(&self, id: &str) -> Option<(usize, usize)> {
        let requirements = self.remote_requirements.get(id)?;
        requirements
            .iter()
            .any(|g| !g.is_empty())
            .then(|| self.counts_for(id, requirements))
    }
    fn counts_for(&self, id: &str, requirements: &[Vec<String>]) -> (usize, usize) {
        let done = requirements
            .iter()
            .filter(|g| g.iter().any(|c| self.has(id, c)))
            .count();
        (done, requirements.len())
    }
    pub fn grant(&mut self, adv: &str, criterion: &str, date: &str) -> bool {
        let m = self.criteria.entry(adv.to_owned()).or_default();
        if m.contains_key(criterion) {
            return false;
        }
        m.insert(criterion.to_owned(), date.to_owned());
        true
    }
    pub fn revoke(&mut self, adv: &str, criterion: &str) -> bool {
        self.criteria
            .get_mut(adv)
            .is_some_and(|m| m.remove(criterion).is_some())
    }
    pub fn from_json(v: &Value) -> Progress {
        let mut p = Progress::default();
        if let Some(o) = v.as_object() {
            for (adv, entry) in o {
                if adv == "DataVersion" {
                    continue;
                }
                if let Some(c) = entry["criteria"].as_object() {
                    let m = p.criteria.entry(adv.clone()).or_default();
                    for (k, d) in c {
                        m.insert(k.clone(), d.as_str().unwrap_or("").to_owned());
                    }
                }
            }
        }
        p
    }
    /// The file as a `Value`, whose object keys come out sorted; write `to_ordered_json` to keep vanilla's order.
    pub fn to_json(&self, tree: &Tree, data_version: i32) -> Value {
        serde_json::to_value(self.to_ordered_json(tree, data_version))
            .expect("saved advancements are string-keyed maps")
    }
    pub fn to_ordered_json(&self, tree: &Tree, data_version: i32) -> SavedAdvancements {
        let mut entries = IndexMap::new(); // ORDER: advancement load order (LinkedHashMap)
        let known = tree.list.iter().map(|a| &a.id);
        let unknown = self
            .criteria
            .keys()
            .filter(|id| !tree.by_id.contains_key(*id));
        // ORDER: writes advancements in load order (`LinkedHashMap`), each advancement's criteria in `HashMap` order.
        for adv in known.chain(unknown) {
            let Some(m) = self.criteria.get(adv).filter(|m| !m.is_empty()) else {
                continue;
            };
            let mut hashed = sunrise_core::java_hash_map::JavaHashMap::default(); // ORDER: AdvancementProgress.criteria (HashMap)
            for (criterion, date) in m {
                hashed.put(criterion.clone(), date);
            }
            let criteria = hashed
                .entries()
                .map(|(criterion, date)| (criterion.clone(), date.as_str().to_owned()))
                .collect();
            let done = tree.get(adv).is_some_and(|a| self.done(a));
            entries.insert(adv.clone(), SavedProgress { criteria, done });
        }
        SavedAdvancements {
            entries,
            data_version,
        }
    }
}

/// A player's advancement file in vanilla save order, which a `serde_json::Value` object cannot keep.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SavedAdvancements {
    entries: IndexMap<String, SavedProgress>, // ORDER: advancement load order (LinkedHashMap)
    data_version: i32,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
struct SavedProgress {
    #[serde(serialize_with = "serialize_pairs")]
    criteria: Vec<(String, String)>, // ORDER: AdvancementProgress.criteria (HashMap)
    done: bool,
}

fn serialize_pairs<S: serde::Serializer>(
    pairs: &[(String, String)],
    serializer: S,
) -> Result<S::Ok, S::Error> {
    serializer.collect_map(pairs.iter().map(|pair| (&pair.0, &pair.1)))
}

impl serde::Serialize for SavedAdvancements {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        let mut map = serializer.serialize_map(Some(self.entries.len() + 1))?;
        for (id, progress) in &self.entries {
            map.serialize_entry(id, progress)?;
        }
        map.serialize_entry("DataVersion", &self.data_version)?;
        map.end()
    }
}

/// What predicates may ask about the world.
pub trait World {
    fn dimension(&self) -> &str;
    /// Whether a predicate can inspect the real block position in this level.
    fn is_loaded(&self, pos: [i32; 3]) -> bool;
    /// Effective rain/thunder booleans, including the level's dimension rules.
    fn weather(&self) -> (bool, bool);
    fn biome(&self, pos: [i32; 3]) -> String;
    fn structures(&self, pos: [i32; 3]) -> Vec<String>;
    /// Block name and properties.
    fn block(&self, pos: [i32; 3]) -> (String, BTreeMap<String, String>);
    /// The registered state, when the world can borrow it without a snapshot.
    fn block_state(&self, _pos: [i32; 3]) -> Option<&sunrise_world::chunk::BlockState> {
        None
    }
    /// Legal values of the actual registered property, unavailable without registry access.
    fn block_property_values(&self, _block: &str, _property: &str) -> Option<Vec<String>> {
        None
    }
    fn fluid(&self, pos: [i32; 3]) -> Option<String>;
    fn can_see_sky(&self, pos: [i32; 3]) -> bool;
    fn light(&self, pos: [i32; 3]) -> i32;
    fn smokey(&self, pos: [i32; 3]) -> bool;
    fn in_tag(&self, registry: &str, tag: &str, id: &str) -> bool;
    /// The block entity's `saveWithFullMetadata` at `pos`, `None` without one.
    fn block_entity_nbt(&self, _pos: [i32; 3]) -> Option<sunrise_core::nbt::Tag> {
        None
    }
    fn block_entity_components(
        &self,
        _pos: [i32; 3],
        saved: &sunrise_core::nbt::Tag,
    ) -> sunrise_core::nbt::Compound {
        crate::block_entity_item::collected_components(saved)
    }
    /// Read-only contents of a loaded named predicate, when this context
    /// supplies a predicate registry. Other contexts keep references absent.
    fn predicate(&self, _id: &str) -> Option<&Value> {
        None
    }
    /// `ItemStack.getComponents`; a world without item prototypes answers the patch alone.
    fn item_components(&self, stack: &crate::items::ItemStack) -> sunrise_core::nbt::Compound {
        let patch = crate::item_data::component_snapshot(stack);
        sunrise_world::loot::copy::components_with_patch(None, patch.as_ref())
    }
}
/// An item stack as predicates see it.
#[derive(Clone, Debug, Default)]
pub struct ItemView {
    pub id: String,
    pub count: u32,
    pub damage: u32,
    pub enchantments: Vec<(String, u32)>,
    pub potion: Option<String>,
    pub custom_name: bool,
    /// The stack itself, whose components component tests read.
    pub stack: Option<crate::items::ItemStack>,
}
/// Query snapshot of supported known movement, in blocks/tick, and actual fall distance.
#[derive(Clone, Copy, Debug)]
pub struct MovementView {
    pub per_tick: [f64; 3],
    pub fall_distance: f64,
}

/// An entity as predicates see it.
#[derive(Clone, Debug, Default)]
pub struct EntityView {
    /// None is unprojected/unsupported, not a fabricated stationary entity.
    pub movement: Option<MovementView>,
    pub kind: String,
    pub position: [f64; 3],
    pub on_fire: bool,
    pub sneaking: bool,
    pub sprinting: bool,
    pub swimming: bool,
    pub flying: bool,
    pub baby: bool,
    pub on_ground: bool,
    /// mainhand, offhand, head, chest, legs, feet, body.
    pub equipment: [Option<ItemView>; 7],
    pub vehicle: Option<Box<EntityView>>,
    /// `Entity.getPassengers`, for `PassengerPredicate`.
    pub passengers: Vec<EntityView>,
    /// Player: what it looks at within 100 blocks (`PlayerPredicate.lookingAt`).
    pub looking_at: Option<Box<EntityView>>,
    pub effects: Vec<(String, i32, i32)>,
    /// Player: game mode name.
    pub gamemode: Option<String>,
    /// Player: the sneak input is held (`Input.shift`, what `input.sneak`
    /// asks; not the sneaking pose).
    pub input_sneak: bool,
    /// Player: its level, statistics, advancements and recipes, as far as
    /// they were filled.
    pub player_facts: PlayerFacts,
    /// Lightning: entities it struck.
    pub struck: Vec<EntityView>,
    /// Lightning: blocks it set on fire (`LightningBolt.blocksSetOnFire`).
    pub blocks_set_on_fire: i32,
    pub fishing_open_water: Option<bool>,
    pub variant: Option<String>,
    /// The data components the entity reports (`Entity.get`): id and value.
    pub components: Vec<(String, String)>,
    /// `Entity.get(CUSTOM_NAME)`: the live Text component, preserving styles
    /// and siblings rather than treating its contents as a registry id.
    pub custom_name: Option<Value>,
    /// The entity as saved (`NbtPredicate.getEntityTagToCompare`), for
    /// `minecraft:nbt`; built only when a criterion may ask (`Tree::tests_nbt`).
    pub nbt: Option<sunrise_core::nbt::Tag>,
    /// `Entity.getTeam().getName()` (a tamed pet answers its owner's team);
    /// `None` without a team or where the identity is not bound.
    pub team: Option<String>,
    /// Existing objective scores for the bound command source holder. `None`
    /// means this context did not bind a scoreboard holder; an empty map is a
    /// real holder without scores. Named predicates snapshot current values.
    pub scores: Option<BTreeMap<String, i32>>, // LOOKUP
}
/// What `PlayerPredicate` reads of a player beyond its entity. Each record
/// is filled only when a criterion may ask for it (`Tree::player_facts_asked`),
/// the food always (two numbers); a predicate that asks for a part left
/// `None` fails.
#[derive(Clone, Default)]
pub struct PlayerFacts {
    /// `Player.experienceLevel`.
    pub level: Option<i32>,
    /// `Player.getFoodData`: `FoodData.getFoodLevel` and
    /// `FoodData.getSaturationLevel`.
    pub food: Option<(i32, f32)>,
    /// `ServerStatsCounter`: stat type -> stat id -> value, both namespaced.
    pub stats: Option<BTreeMap<String, BTreeMap<String, i32>>>, // LOOKUP
    /// `PlayerAdvancements`: the loaded advancements and the player's
    /// progress in them.
    pub advancements: Option<(Arc<Tree>, Progress)>,
    /// `ServerRecipeBook`: the known recipe ids.
    pub recipes: Option<BTreeSet<String>>, // LOOKUP
}
impl std::fmt::Debug for PlayerFacts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PlayerFacts")
            .field("level", &self.level)
            .field("food", &self.food)
            .field("stats", &self.stats)
            .field(
                "advancements",
                &self.advancements.as_ref().map(|(_, p)| p.criteria.len()),
            )
            .field("recipes", &self.recipes.as_ref().map(BTreeSet::len))
            .finish()
    }
}
fn range_f(v: &Value, x: f64) -> bool {
    match v {
        Value::Null => true,
        Value::Number(n) => n.as_f64().is_some_and(|n| (n - x).abs() < 1e-9),
        Value::Object(o) => {
            o.get("min").and_then(Value::as_f64).is_none_or(|m| x >= m)
                && o.get("max").and_then(Value::as_f64).is_none_or(|m| x <= m)
        }
        _ => false,
    }
}
pub fn range_i(v: &Value, x: i64) -> bool {
    range_f(v, x as f64)
}
/// `Identifier::bySeparator`: an omitted or empty namespace defaults to `minecraft:`.
pub fn full(id: &str) -> std::borrow::Cow<'_, str> {
    match id.split_once(':') {
        Some(("", path)) => format!("minecraft:{path}").into(),
        Some(_) => id.into(),
        None => format!("minecraft:{id}").into(),
    }
}
/// The entry of a map keyed by registry ids (`Identifier.parse` on the key),
/// such as an item predicate's `components` or `predicates`.
fn keyed<'a>(map: &'a Value, id: &str) -> Option<&'a Value> {
    map.as_object()?
        .iter()
        .find(|(k, _)| full(k) == id)
        .map(|(_, v)| v)
}
/// A registry id, `#tag`, or list matched against one id.
pub fn id_matches(v: &Value, registry: &str, id: &str, w: &dyn World) -> bool {
    match v {
        Value::Null => true,
        Value::String(s) => match s.strip_prefix('#') {
            Some(tag) => w.in_tag(registry, &full(tag), id),
            None => full(s) == id,
        },
        Value::Array(a) => a.iter().any(|x| id_matches(x, registry, id, w)),
        _ => false,
    }
}
/// Why an `EntityTypePredicate` value cannot be decoded as a `HolderSet<EntityType<?>>`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EntityTypePredicateError {
    /// The predicate value is not an entity type id string, `#tag` string, or list of id strings.
    ExpectedHolderSet,
    /// A direct list element is not an entity type id string.
    ExpectedIdInList,
    /// A direct list contains a `#tag` entry, which vanilla `HolderSetCodec` rejects.
    TagInList(String),
    /// An entity type id or `#tag` name is not a valid `Identifier`.
    InvalidIdentifier(String),
}

impl std::fmt::Display for EntityTypePredicateError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ExpectedHolderSet => {
                f.write_str("entity type predicate must be an entity type id, list of ids, or #tag")
            }
            Self::ExpectedIdInList => {
                f.write_str("entity type predicate list elements must be entity type id strings")
            }
            Self::TagInList(tag) => {
                write!(f, "entity type predicate list cannot contain tag '{tag}'")
            }
            Self::InvalidIdentifier(raw) => {
                write!(f, "invalid entity type predicate identifier '{raw}'")
            }
        }
    }
}

impl std::error::Error for EntityTypePredicateError {}

fn canonical_predicate_id(
    raw: &str,
) -> Result<std::borrow::Cow<'_, str>, EntityTypePredicateError> {
    if raw.is_empty() || raw.ends_with(':') || sunrise_core::identifier::validate(raw).is_err() {
        return Err(EntityTypePredicateError::InvalidIdentifier(raw.to_owned()));
    }
    Ok(full(raw))
}

/// `EntityTypePredicate.test`: validate and match an entity type id, list of ids, or `#tag`.
pub fn entity_type(v: &Value, id: &str, w: &dyn World) -> Result<bool, EntityTypePredicateError> {
    match v {
        Value::String(s) => match s.strip_prefix('#') {
            Some(tag) => {
                let tag = canonical_predicate_id(tag)?;
                Ok(w.in_tag("entity_type", &tag, id))
            }
            None => Ok(canonical_predicate_id(s)? == id),
        },
        Value::Array(items) => {
            let mut matched = false;
            for item in items {
                let Some(s) = item.as_str() else {
                    return Err(EntityTypePredicateError::ExpectedIdInList);
                };
                if s.starts_with('#') {
                    return Err(EntityTypePredicateError::TagInList(s.to_owned()));
                }
                if canonical_predicate_id(s)? == id {
                    matched = true;
                }
            }
            Ok(matched)
        }
        _ => Err(EntityTypePredicateError::ExpectedHolderSet),
    }
}
/// `PotionsPredicate`: the potion in a `HolderSet`, plus a `CollectionPredicate`
/// over the potion's effects (`contains`, `count`, `size`).
pub fn potions(v: &Value, potion: Option<&str>, w: &dyn World) -> bool {
    if v.is_null() {
        return true;
    }
    if !v["potions"].is_null() && !potion.is_some_and(|p| id_matches(&v["potions"], "potion", p, w))
    {
        return false;
    }
    let c = &v["effects"];
    if c.is_null() {
        return true;
    }
    let effects: Vec<(String, i32, i32)> = potion
        .and_then(crate::brewing::potion)
        .map(|d| {
            d.effects
                .iter()
                .map(|(id, dur, amp)| (format!("minecraft:{id}"), *amp, *dur))
                .collect()
        })
        .unwrap_or_default();
    // `MobEffectsPredicate.test`: the one listed effect, amplifier and duration.
    let test = |pred: &Value, e: &(String, i32, i32)| {
        pred.as_object().is_some_and(|m| {
            m.iter()
                .find(|(k, _)| full(k) == e.0)
                .is_some_and(|(_, want)| {
                    range_i(&want["amplifier"], i64::from(e.1))
                        && range_i(&want["duration"], i64::from(e.2))
                        && want["ambient"].as_bool().is_none_or(|b| !b)
                        && want["visible"].as_bool().is_none_or(|b| b)
                })
        })
    };
    c["contains"]
        .as_array()
        .is_none_or(|l| l.iter().all(|p| effects.iter().any(|e| test(p, e))))
        && c["count"].as_array().is_none_or(|l| {
            l.iter().all(|entry| {
                let n = effects.iter().filter(|e| test(&entry["test"], e)).count();
                range_i(&entry["count"], n as i64)
            })
        })
        && range_i(&c["size"], effects.len() as i64)
}
fn reads_components(v: &Value) -> bool {
    ["components", "predicates"]
        .iter()
        .any(|key| v[*key].as_object().is_some_and(|map| !map.is_empty()))
}
/// `item` over a stack whose view is built only if the predicate reads past id and count.
pub fn item_deferred<'a>(
    v: &Value,
    id: &str,
    count: u32,
    view: impl FnOnce() -> &'a ItemView,
    w: &dyn World,
) -> bool {
    v.is_null()
        || id_matches(&v["items"], "item", id, w)
            && range_i(&v["count"], i64::from(count))
            && (!reads_components(v) || item(v, view(), w))
}
/// `ItemPredicate`.
pub fn item(v: &Value, it: &ItemView, w: &dyn World) -> bool {
    if v.is_null() {
        return true;
    }
    if !id_matches(&v["items"], "item", &it.id, w) {
        return false;
    }
    if !range_i(&v["count"], i64::from(it.count)) {
        return false;
    }
    if !reads_components(v) {
        return true;
    }
    let (comps, preds) = (&v["components"], &v["predicates"]);
    // `ItemStack.EMPTY` has no components.
    let have = if it.count == 0 || it.id == "minecraft:air" {
        Some(Default::default())
    } else {
        it.stack.as_ref().map(|stack| w.item_components(stack))
    };
    let none = Default::default();
    if !sunrise_world::loot::exact_components_match(comps, have.as_ref().unwrap_or(&none)) {
        return false;
    }
    if let Some(list) = keyed(preds, "minecraft:enchantments").and_then(Value::as_array) {
        let enchantments: Vec<(String, u32)> = have.as_ref().map_or_else(
            || it.enchantments.clone(),
            |c| {
                let levels = c.get_str("minecraft:enchantments");
                sunrise_world::loot::item_predicates::enchantment_levels(levels)
                    .into_iter()
                    .map(|(id, level)| (id, level.max(0) as u32))
                    .collect()
            },
        );
        for e in list {
            let ok = enchantments.iter().any(|(id, lvl)| {
                id_matches(&e["enchantments"], "enchantment", id, w)
                    && range_i(&e["levels"], i64::from(*lvl))
            });
            if !ok {
                return false;
            }
        }
    }
    if let Some(bounds) = keyed(preds, "minecraft:damage").filter(|d| d.is_object()) {
        // `DamagePredicate`: DAMAGE is required; durability is MAX_DAMAGE less it.
        let int = |id: &str| {
            let tag = have.as_ref().and_then(|c| c.get_str(id));
            tag.and_then(sunrise_core::nbt::numeric_int).map(i64::from)
        };
        let damage = match have {
            Some(_) => int("minecraft:damage"),
            None => Some(i64::from(it.damage)),
        };
        let Some(damage) = damage else { return false };
        let durability = int("minecraft:max_damage").unwrap_or(0) - damage;
        if !range_i(&bounds["durability"], durability) || !range_i(&bounds["damage"], damage) {
            return false;
        }
    }
    // `CustomDataPredicate.matches`: typed subset matching of the stack's data.
    if let Some(pattern) = keyed(preds, "minecraft:custom_data")
        && let Some(components) = &have
    {
        let data = match components.get_str("minecraft:custom_data") {
            Some(sunrise_core::nbt::Tag::Compound(data)) => Some(data),
            _ => None,
        };
        if !sunrise_world::loot::custom_data_matches(pattern, data) {
            return false;
        }
    }
    true
}
/// `LockCode.canUnlock`: a spectator opens any container; otherwise the
/// player's main hand must match the lock's `ItemPredicate`. An empty hand
/// holds nothing to match (`getMainHandItem` is `ItemStack.EMPTY`), while
/// `LockCode.NO_LOCK`'s empty predicate takes any stack.
pub fn can_unlock(
    lock: &Value,
    spectator: bool,
    main_hand: Option<&ItemView>,
    w: &dyn World,
) -> bool {
    let empty = ItemView::default();
    spectator || item(lock, main_hand.unwrap_or(&empty), w)
}
/// `BlockPredicate.matches(level, pos)`: nothing matches where the level is not loaded.
pub fn block(v: &Value, pos: [i32; 3], w: &dyn World) -> bool {
    if v.is_null() {
        return true;
    }
    if !w.is_loaded(pos) {
        return false;
    }
    let borrowed = w.block_state(pos);
    let owned = borrowed.is_none().then(|| w.block(pos));
    let name = borrowed
        .map(|state| state.name.as_str())
        .or_else(|| owned.as_ref().map(|(name, _)| name.as_str()))
        .unwrap_or_default();
    id_matches(&v["blocks"], "block", name, w)
        && block_properties_match(
            &v["state"],
            name,
            |key| match borrowed {
                Some(state) => state.properties.get(key),
                None => owned.as_ref().and_then(|(_, props)| props.get(key)),
            },
            w,
        )
        && (!sunrise_world::loot::reads_block_entity(v) || {
            // `matchesBlockEntity`: the block entity's `saveWithFullMetadata` holds the NBT
            // pattern and its collected components pass the matchers; no block entity fails.
            let nbt = w.block_entity_nbt(pos);
            let components = || {
                nbt.as_ref()
                    .map(|saved| w.block_entity_components(pos, saved))
            };
            let tags = |registry: &str, tag: &str, id: &str| w.in_tag(registry, tag, id);
            let stored = |id: &str, patch: &[(String, Option<sunrise_core::nbt::Tag>)]| {
                let prototype = w.item_components(&crate::items::ItemStack::new(id, 1));
                sunrise_world::loot::copy::stack_components(Some(&prototype), patch)
            };
            sunrise_world::loot::block_entity_matches(v, nbt.as_ref(), components, &stored, &tags)
        })
}

/// `StatePropertiesPredicate` on either the world block or an event's `BLOCK_STATE`.
fn block_properties_match<'a>(
    state: &Value,
    block: &str,
    property: impl Fn(&str) -> Option<&'a String>,
    w: &dyn World,
) -> bool {
    state.as_object().into_iter().flatten().all(|(key, want)| {
        let Some(have) = property(key) else {
            return false;
        };
        match want {
            Value::String(s) => have == s,
            Value::Bool(b) => have == if *b { "true" } else { "false" },
            Value::Number(n) => *have == n.to_string(),
            Value::Object(bounds) => w
                .block_property_values(block, key)
                .is_some_and(|domain| state_ranges::matches(bounds, have, &domain)),
            _ => false,
        }
    })
}

/// `BlockPredicate.matchesBlockEntity`: the block entity's data holds the pattern
/// (`NbtPredicate.matches`, `NbtUtils.compareNbt`); no block entity fails.
fn block_entity_matches(
    nbt: &Value,
    actual: impl FnOnce() -> Option<sunrise_core::nbt::Tag>,
) -> bool {
    nbt.is_null()
        || sunrise_world::loot::nbt_predicate_tag(nbt).is_some_and(|pattern| {
            matches!(pattern, sunrise_core::nbt::Tag::Compound(_))
                && crate::nbt_path::compare_nbt(&pattern, actual().as_ref())
        })
}
/// `LocationCheck.test` for a predicate context: [`location`] at the block centre of
/// `block_pos` (else `origin`), through the loot engines' [`sunrise_world::loot::LootLocation`].
pub fn location_check(
    v: &Value,
    block_pos: Option<[i32; 3]>,
    origin: [f64; 3],
    w: &dyn World,
) -> bool {
    let origin = block_pos.map_or(origin, |b| b.map(|c| f64::from(c) + 0.5));
    loot_location(origin, &|predicate, at| location(predicate, at, w)).check(v)
}
/// The `ORIGIN` and level a loot roll's location checks read, with `level` answering
/// [`location`] against the roll's world.
pub fn loot_location<'a>(
    origin: [f64; 3],
    level: &'a dyn Fn(&Value, [f64; 3]) -> bool,
) -> sunrise_world::loot::LootLocation<'a> {
    sunrise_world::loot::LootLocation { origin, level }
}
/// `LocationPredicate`.
pub fn location(v: &Value, p: [f64; 3], w: &dyn World) -> bool {
    if v.is_null() {
        return true;
    }
    let pos = [
        p[0].floor() as i32,
        p[1].floor() as i32,
        p[2].floor() as i32,
    ];
    let posv = &v["position"];
    if !range_f(&posv["x"], p[0]) || !range_f(&posv["y"], p[1]) || !range_f(&posv["z"], p[2]) {
        return false;
    }
    if let Some(d) = v["dimension"].as_str()
        && full(d) != w.dimension()
    {
        return false;
    }
    // LocationPredicate and its Light/Block/Fluid predicates ask for a loaded
    // position only when they read those world facts. A coordinate-only check
    // and a match against the event's supplied block state do not require it.
    if ["biomes", "structures", "smokey", "light", "block", "fluid"]
        .iter()
        .any(|&key| !v[key].is_null())
        && !w.is_loaded(pos)
    {
        return false;
    }
    if !v["biomes"].is_null() && !id_matches(&v["biomes"], "worldgen/biome", &w.biome(pos), w) {
        return false;
    }
    if !v["structures"].is_null() {
        let here = w.structures(pos);
        if !here
            .iter()
            .any(|s| id_matches(&v["structures"], "worldgen/structure", s, w))
        {
            return false;
        }
    }
    if let Some(b) = v["smokey"].as_bool()
        && b != w.smokey(pos)
    {
        return false;
    }
    if !v["light"].is_null() && !range_i(&v["light"]["light"], i64::from(w.light(pos))) {
        return false;
    }
    if !v["block"].is_null() && !block(&v["block"], pos, w) {
        return false;
    }
    if !v["fluid"].is_null() {
        let Some(f) = w.fluid(pos) else {
            return false;
        };
        if !id_matches(&v["fluid"]["fluids"], "fluid", &f, w) {
            return false;
        }
    }
    v["can_see_sky"]
        .as_bool()
        .is_none_or(|b| b == w.can_see_sky(pos))
}
/// `DataComponentExactPredicate.test` on an entity: every expected
/// component equals what the entity reports (absent ones never match).
fn components(expected: &Value, entity: &EntityView) -> bool {
    expected.as_object().is_some_and(|o| {
        o.iter().all(|(id, want)| {
            let id = full(id);
            if id == "minecraft:custom_name" {
                return entity.custom_name.as_ref().is_some_and(|have| {
                    crate::scoreboard::canonical_component(have)
                        == crate::scoreboard::canonical_component(want)
                });
            }
            want.as_str().is_some_and(|want| {
                entity
                    .components
                    .iter()
                    .any(|(k, v)| full(k) == id && full(v) == full(want))
            })
        })
    })
}
/// `DistancePredicate.matches` between two points.
pub fn distance(v: &Value, a: [f64; 3], b: [f64; 3]) -> bool {
    let d = [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
    range_f(&v["x"], d[0].abs())
        && range_f(&v["y"], d[1].abs())
        && range_f(&v["z"], d[2].abs())
        && range_f(&v["horizontal"], (d[0] * d[0] + d[2] * d[2]).sqrt())
        && range_f(
            &v["absolute"],
            (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt(),
        )
}
/// `MinMaxBounds.Doubles.matches` and `matchesSqr`, only for movement predicates.
fn movement_range(v: &Value, value: f64, squared: bool) -> bool {
    let (mut min, mut max) = match v {
        Value::Null => (None, None),
        Value::Number(n) => {
            let Some(n) = n.as_f64() else { return false };
            (Some(n), Some(n))
        }
        Value::Object(o) => {
            let read = |key| match o.get(key) {
                None => Some(None),
                Some(n) => n.as_f64().map(Some),
            };
            let (Some(min), Some(max)) = (read("min"), read("max")) else {
                return false;
            };
            (min, max)
        }
        _ => return false,
    };
    if squared {
        min = min.map(|n| n * n);
        max = max.map(|n| n * n);
    }
    if min.is_some_and(|n| n > value) {
        return false;
    }
    max.is_none_or(|n| n >= value)
}

/// `MovementPredicate.matches`: known movement is scaled by 20 before the ordered tests.
fn movement(p: &Value, m: MovementView) -> bool {
    if !p.is_object() {
        return false;
    }
    let [x, y, z] = m.per_tick.map(|v| v * 20.0);
    movement_range(&p["x"], x, false)
        && movement_range(&p["y"], y, false)
        && movement_range(&p["z"], z, false)
        && movement_range(&p["speed"], x * x + y * y + z * z, true)
        && movement_range(&p["horizontal_speed"], x * x + z * z, true)
        && movement_range(&p["vertical_speed"], y.abs(), false)
        && movement_range(&p["fall_distance"], m.fall_distance, false)
}

/// `EntityPredicate` (26.x keyed sub-predicates).
pub fn entity(v: &Value, e: &EntityView, w: &dyn World, origin: [f64; 3]) -> bool {
    if v.is_null() {
        return true;
    }
    let Some(o) = v.as_object() else {
        return false;
    };
    for (key, p) in o {
        // `EntityPredicate.CODEC`: the keys are sub-predicate type ids.
        let ok = match &*full(key) {
            "minecraft:entity_type" => entity_type(p, &e.kind, w).unwrap_or(false),
            "minecraft:location" => location(p, e.position, w),
            "minecraft:stepping_on" => {
                location(p, [e.position[0], e.position[1] - 0.5, e.position[2]], w)
            }
            "minecraft:distance" => distance(p, e.position, origin),
            "minecraft:movement" => e.movement.is_some_and(|m| movement(p, m)),
            "minecraft:flags" => {
                let f = |k: &str, have: bool| p[k].as_bool().is_none_or(|want| want == have);
                f("is_on_fire", e.on_fire)
                    && f("is_sneaking", e.sneaking)
                    && f("is_sprinting", e.sprinting)
                    && f("is_swimming", e.swimming)
                    && f("is_flying", e.flying)
                    && f("is_baby", e.baby)
                    && f("is_on_ground", e.on_ground)
            }
            "minecraft:equipment" => {
                let slots = [
                    "mainhand", "offhand", "head", "chest", "legs", "feet", "body",
                ];
                slots.iter().enumerate().all(|(i, s)| {
                    p[*s].is_null()
                        || e.equipment[i]
                            .as_ref()
                            .is_some_and(|it| item(&p[*s], it, w))
                })
            }
            "minecraft:vehicle" => e
                .vehicle
                .as_ref()
                .is_some_and(|veh| entity(p, veh, w, origin)),
            // PassengerPredicate.matches: any passenger matches the nested predicate.
            "minecraft:passenger" => e
                .passengers
                .iter()
                .any(|passenger| entity(p, passenger, w, origin)),
            "minecraft:effects" => p.as_object().is_some_and(|m| {
                m.iter().all(|(id, want)| {
                    e.effects.iter().any(|(eid, amp, dur)| {
                        *eid == full(id)
                            && range_i(&want["amplifier"], i64::from(*amp))
                            && range_i(&want["duration"], i64::from(*dur))
                    })
                })
            }),
            // `EntityNbtPredicate.matches`: the entity's compound holds the
            // pattern (`NbtUtils.compareNbt`); no compound known fails.
            "minecraft:nbt" => p.as_str().is_some_and(|s| {
                sunrise_core::nbt::parse_snbt(s).is_ok_and(|(pattern, _)| {
                    crate::nbt_path::compare_nbt(&pattern, e.nbt.as_ref())
                })
            }),
            "minecraft:type_specific/player" => {
                // `PlayerPredicate.matches`: `instanceof ServerPlayer` first,
                // then the game mode, what it looks at and its `input`.
                e.kind == "minecraft:player"
                    && p["gamemode"].as_array().is_none_or(|modes| {
                        e.gamemode
                            .as_deref()
                            .is_some_and(|g| modes.iter().any(|m| m.as_str() == Some(g)))
                    })
                    && (p["looking_at"].is_null()
                        || e.looking_at
                            .as_ref()
                            .is_some_and(|t| entity(&p["looking_at"], t, w, origin)))
                    && (p["input"].is_null() || input(&p["input"], e))
                    && player_facts(p, &e.player_facts)
            }
            "minecraft:type_specific/lightning" => {
                range_i(&p["blocks_set_on_fire"], i64::from(e.blocks_set_on_fire))
                    && (p["entity_struck"].is_null()
                        || e.struck
                            .iter()
                            .any(|s| entity(&p["entity_struck"], s, w, origin)))
            }
            "minecraft:type_specific/fishing_hook" => p["in_open_water"]
                .as_bool()
                .is_none_or(|want| e.fishing_open_water == Some(want)),
            "minecraft:components" => components(p, e),
            // `TeamPredicate.matches`: a non-null effective team whose name
            // equals the string exactly.
            "minecraft:team" => {
                matches!((p.as_str(), &e.team), (Some(want), Some(have)) if want == have)
            }
            "minecraft:predicates" => true,
            _ => false,
        };
        if !ok {
            return false;
        }
    }
    true
}
/// The rest of `PlayerPredicate.matches` (expected from it): the experience
/// level in the `level` bounds; the food (`FoodPredicate.matches`); each
/// `stats` entry's value (0 when never counted) in its bounds; each listed
/// recipe known or not as asked; each listed advancement loaded, and done or
/// not, or each named criterion of it granted or not. A field asked of facts
/// that weren't filled fails.
fn player_facts(p: &Value, f: &PlayerFacts) -> bool {
    let level = &p["level"];
    if !level.is_null() && !f.level.is_some_and(|l| range_i(level, i64::from(l))) {
        return false;
    }
    // `FoodPredicate.matches`: the food level in `level`, then the
    // saturation (a float, compared as a double) in `saturation`.
    let food = &p["food"];
    if !food.is_null() {
        let Some((level, saturation)) = f.food else {
            return false;
        };
        if !range_i(&food["level"], i64::from(level))
            || !range_f(&food["saturation"], f64::from(saturation))
        {
            return false;
        }
    }
    let stats = &p["stats"];
    if !stats.is_null() {
        let Some(list) = stats.as_array() else {
            return false;
        };
        // `StatMatcher.matches`: the counter's value for the type's stat.
        let ok = list.is_empty()
            || f.stats.as_ref().is_some_and(|counts| {
                list.iter().all(|m| {
                    let (Some(ty), Some(stat)) = (m["type"].as_str(), m["stat"].as_str()) else {
                        return false;
                    };
                    let value = counts
                        .get(&*full(ty))
                        .and_then(|of| of.get(&*full(stat)))
                        .copied()
                        .unwrap_or(0);
                    range_i(&m["value"], i64::from(value))
                })
            });
        if !ok {
            return false;
        }
    }
    let recipes = &p["recipes"];
    if !recipes.is_null() {
        let Some(map) = recipes.as_object() else {
            return false;
        };
        let ok = map.is_empty()
            || f.recipes.as_ref().is_some_and(|known| {
                map.iter().all(|(id, want)| {
                    want.as_bool()
                        .is_some_and(|want| known.contains(&*full(id)) == want)
                })
            });
        if !ok {
            return false;
        }
    }
    let advancements = &p["advancements"];
    if !advancements.is_null() {
        let Some(map) = advancements.as_object() else {
            return false;
        };
        let ok = map.is_empty()
            || f.advancements.as_ref().is_some_and(|(tree, progress)| {
                map.iter().all(|(id, want)| {
                    // An advancement that isn't loaded matches nothing.
                    let Some(a) = tree.get(&full(id)) else {
                        return false;
                    };
                    match want {
                        // `AdvancementDonePredicate`.
                        Value::Bool(want) => progress.done(a) == *want,
                        // ORDER-FREE: all() of pure checks; a criterion the advancement lacks matches nothing
                        Value::Object(criteria) => criteria.iter().all(|(name, want)| {
                            want.as_bool().is_some_and(|want| {
                                a.criteria.iter().any(|c| c.name == *name) // ORDER-FREE: any(), Vec
                                    && progress.has(&a.id, name) == want
                            })
                        }),
                        _ => false,
                    }
                })
            });
        if !ok {
            return false;
        }
    }
    true
}
/// `InputPredicate.matches`: the player's held inputs. The sneak input is
/// what the game holds; the other inputs have no source here yet and count
/// as unconstrained.
fn input(p: &Value, e: &EntityView) -> bool {
    p["sneak"]
        .as_bool()
        .is_none_or(|want| want == e.input_sneak)
}
/// `KilledByArrowTrigger.TriggerInstance.matches`: the weapon, each listed
/// victim condition matched by a distinct victim, and the count of entity types.
pub fn killed_by_arrow(
    c: &Value,
    me: &EntityView,
    victims: &[EntityView],
    weapon: Option<&ItemView>,
    w: &dyn World,
) -> bool {
    fn ctx<'a>(e: &'a EntityView, me: &EntityView) -> Entities<'a> {
        Entities {
            this: Some(e),
            origin: me.position,
            tool: None,
            event_block: None,
            target: None,
            interacting: None,
        }
    }
    if !conditions(&c["player"], &ctx(me, me), w) {
        return false;
    }
    if !c["fired_from_weapon"].is_null()
        && !weapon.is_some_and(|it| item(&c["fired_from_weapon"], it, w))
    {
        return false;
    }
    let mut left: Vec<&EntityView> = victims.iter().collect();
    for want in c["victims"].as_array().into_iter().flatten() {
        let Some(i) = left.iter().position(|e| conditions(want, &ctx(e, me), w)) else {
            return false;
        };
        left.remove(i);
    }
    let kinds: BTreeSet<&str> = victims.iter().map(|e| e.kind.as_str()).collect(); // LOOKUP
    range_i(&c["unique_entity_types"], kinds.len() as i64)
}
/// `KilledTrigger.TriggerInstance.matches`: the player, the other entity
/// (the one killed, or the killer for `entity_killed_player`) and the
/// killing blow (none: any `killing_blow` fails).
pub fn killed(
    c: &Value,
    me: &EntityView,
    target: &EntityView,
    blow: Option<&DamageView>,
    w: &dyn World,
) -> bool {
    let pctx = Entities {
        this: Some(me),
        origin: me.position,
        tool: None,
        event_block: None,
        target: None,
        interacting: None,
    };
    let ectx = Entities {
        this: Some(target),
        ..pctx
    };
    let blow_ok = c["killing_blow"].is_null()
        || blow.is_some_and(|d| damage_source(&c["killing_blow"], d, w, me.position));
    conditions(&c["player"], &pctx, w) && conditions(&c["entity"], &ectx, w) && blow_ok
}
/// A blow recorded by its damage type and causing entity, as `killing_blow`
/// sees it: the projectile those types name is the direct entity, at `at`;
/// otherwise the causing entity dealt it itself (`DamageSource.isDirect`).
pub fn recorded_blow(kind: String, source: Option<EntityView>, at: [f64; 3]) -> DamageView {
    let projectile = match kind.as_str() {
        "minecraft:arrow" => Some("minecraft:arrow"),
        "minecraft:fireball" | "minecraft:small_fireball" => Some("minecraft:fireball"),
        "minecraft:wither_skull" => Some("minecraft:wither_skull"),
        "minecraft:fireworks" => Some("minecraft:firework_rocket"),
        _ => None,
    };
    DamageView {
        kind,
        is_direct: projectile.is_none(),
        direct: match projectile {
            Some(kind) => Some(EntityView {
                kind: kind.into(),
                position: at,
                ..Default::default()
            }),
            None => source.clone(),
        },
        source,
        ..Default::default()
    }
}
/// A damage event as `DamagePredicate` sees it.
#[derive(Clone, Debug, Default)]
pub struct DamageView {
    /// The damage type id (`minecraft:arrow`).
    pub kind: String,
    /// `DamageSource.getDirectEntity` and `getEntity`.
    pub direct: Option<EntityView>,
    pub source: Option<EntityView>,
    /// `DamageSource.isDirect`: the direct entity is the causing one.
    pub is_direct: bool,
    /// The damage before and after the shield took its share.
    pub original: f32,
    pub actual: f32,
    pub blocked: bool,
}
/// `DamagePredicate`, with its `DamageSourcePredicate` as `type`.
pub fn damage(v: &Value, d: &DamageView, w: &dyn World, origin: [f64; 3]) -> bool {
    if v.is_null() {
        return true;
    }
    let by = |key: &str, e: &Option<EntityView>| {
        v[key].is_null() || e.as_ref().is_some_and(|e| entity(&v[key], e, w, origin))
    };
    if !range_f(&v["dealt"], f64::from(d.original))
        || !range_f(&v["taken"], f64::from(d.actual))
        || !by("source_entity", &d.source)
        || v["blocked"].as_bool().is_some_and(|b| b != d.blocked)
    {
        return false;
    }
    damage_source(&v["type"], d, w, origin)
}
/// `DamageSourcePredicate`: the damage type's tags and the entities behind it.
pub fn damage_source(ty: &Value, d: &DamageView, w: &dyn World, origin: [f64; 3]) -> bool {
    if ty.is_null() {
        return true;
    }
    let tags_ok = ty["tags"].as_array().into_iter().flatten().all(|t| {
        // `TagPredicate`: a `HolderSet`, like `id_matches`.
        id_matches(&t["id"], "damage_type", &d.kind, w) == t["expected"].as_bool().unwrap_or(true)
    });
    let direct_ok = ty["direct_entity"].is_null()
        || d.direct
            .as_ref()
            .is_some_and(|e| entity(&ty["direct_entity"], e, w, origin));
    let source_ok = ty["source_entity"].is_null()
        || d.source
            .as_ref()
            .is_some_and(|e| entity(&ty["source_entity"], e, w, origin));
    tags_ok && direct_ok && source_ok && ty["is_direct"].as_bool().is_none_or(|b| b == d.is_direct)
}
/// The entities a loot-style condition list may refer to.
pub struct Entities<'a> {
    pub this: Option<&'a EntityView>,
    pub origin: [f64; 3],
    pub tool: Option<&'a ItemView>,
    pub event_block: Option<BlockEvent<'a>>,
    /// `LootContextParams.TARGET_ENTITY`.
    pub target: Option<&'a EntityView>,
    /// `LootContextParams.INTERACTING_ENTITY`.
    pub interacting: Option<&'a EntityView>,
}
/// The block-use event's `BLOCK_STATE` and optional `BLOCK_ENTITY`, not a `LocationPredicate` read.
#[derive(Clone, Copy)]
pub struct BlockEvent<'a> {
    pub state: &'a sunrise_world::chunk::BlockState,
    /// The position of `BLOCK_ENTITY` when the event carries that parameter. The immutable view
    /// can read its NBT on demand, and returns none when there is no block entity there.
    pub block_entity: Option<[i32; 3]>,
}

impl<'a> Entities<'a> {
    /// A `LootContext.EntityTarget` of this context; the targets a context
    /// does not carry (`attacker`, `direct_attacker`, `attacking_player`)
    /// select nothing.
    fn entity(&self, name: &str) -> Option<&'a EntityView> {
        match name {
            "this" => self.this,
            "target_entity" => self.target,
            "interacting_entity" => self.interacting,
            _ => None,
        }
    }
}
/// Conditions shared by item/entity interactions and thrown-item pickups.
pub fn item_entity(
    v: &Value,
    player: &EntityView,
    target: &EntityView,
    stack: &ItemView,
    w: &dyn World,
) -> bool {
    let pctx = Entities {
        this: Some(player),
        origin: player.position,
        tool: None,
        event_block: None,
        target: None,
        interacting: None,
    };
    let ectx = Entities {
        this: Some(target),
        ..pctx
    };
    conditions(&v["player"], &pctx, w)
        && conditions(&v["entity"], &ectx, w)
        && item(&v["item"], stack, w)
}

/// `RecipeCraftedTrigger.TriggerInstance.matches`: each ingredient predicate
/// takes a different one of the stacks used, in order.
pub fn recipe_ingredients(v: &Value, used: &[ItemView], w: &dyn World) -> bool {
    let Some(preds) = v.as_array() else {
        return true;
    };
    let mut remaining: Vec<&ItemView> = used.iter().collect();
    preds.iter().all(|p| {
        let Some(i) = remaining.iter().position(|it| item(p, it, w)) else {
            return false;
        };
        remaining.remove(i);
        true
    })
}

/// A `ContextAwarePredicate`: a list of loot conditions (or one condition).
/// Invalid references are distinct from false: inversion must not accept them.
pub fn conditions(v: &Value, ctx: &Entities, w: &dyn World) -> bool {
    references_valid(v, w) && conditions_with(v, ctx, &mut |v, ctx| condition_leaf(v, ctx, w))
}

/// Every named predicate `v` reaches is loaded, and none reaches itself.
/// `Validatable.validateHolder` checks every typed reference before boolean
/// short-circuiting; this is evaluation, not registry/startup admission.
pub fn references_valid(v: &Value, w: &dyn World) -> bool {
    enum Visit<'v> {
        Condition(&'v Value),
        Leave(std::borrow::Cow<'v, str>),
    }
    let mut active = BTreeSet::new(); // LOOKUP
    let mut pending = Vec::new();
    let mut first = Some(Visit::Condition(v));
    while let Some(visit) = first.take().or_else(|| pending.pop()) {
        let v = match visit {
            Visit::Condition(v) => v,
            Visit::Leave(id) => {
                active.remove(&id);
                continue;
            }
        };
        match v {
            Value::String(id) => {
                let id = full(id);
                let Some(definition) = w.predicate(&id) else {
                    return false;
                };
                if !active.insert(id.clone()) {
                    return false;
                }
                pending.push(Visit::Leave(id));
                pending.push(Visit::Condition(definition));
            }
            Value::Array(list) => pending.extend(list.iter().rev().map(Visit::Condition)),
            Value::Object(o) => {
                let kind = o
                    .get("condition")
                    .or_else(|| o.get("type"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                match &*full(kind) {
                    "minecraft:inverted" => pending.push(Visit::Condition(&v["term"])),
                    "minecraft:all_of" | "minecraft:any_of" => {
                        pending.extend(terms(v).iter().rev().map(Visit::Condition));
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
    true
}

/// `terms` as `HolderSetCodec` reads it: a list, or one holder alone; a `#tag` is not expanded.
fn terms(v: &Value) -> &[Value] {
    match &v["terms"] {
        Value::Array(list) => list,
        Value::Null => &[],
        Value::String(tag) if tag.starts_with('#') => &[],
        one => std::slice::from_ref(one),
    }
}

/// The existing condition traversal with a caller-owned leaf context.
/// Leaves run synchronously, in order, with normal boolean short-circuiting.
pub fn conditions_with(
    v: &Value,
    ctx: &Entities,
    test: &mut dyn FnMut(&Value, &Entities) -> bool,
) -> bool {
    match v {
        Value::Null => true,
        Value::Array(list) => list.iter().all(|c| conditions_with(c, ctx, test)),
        Value::Object(o) if o.contains_key("condition") || o.contains_key("type") => {
            let ty = o
                .get("condition")
                .or_else(|| o.get("type"))
                .and_then(Value::as_str)
                .unwrap_or("");
            match &*full(ty) {
                "minecraft:inverted" => !conditions_with(&v["term"], ctx, test),
                "minecraft:all_of" => terms(v).iter().all(|t| conditions_with(t, ctx, test)),
                "minecraft:any_of" => terms(v).iter().any(|t| conditions_with(t, ctx, test)),
                _ => test(v, ctx),
            }
        }
        _ => test(v, ctx),
    }
}

/// `LootItemRandomChanceCondition.test`: evaluate a literal float chance,
/// then always draw once, including at zero and one. Other provider forms
/// and additional fields are not supported by this bounded context.
pub fn literal_random_chance(v: &Value, draw: &mut dyn FnMut() -> f32) -> Option<bool> {
    let o = v.as_object()?;
    let ty = o.get("condition").or_else(|| o.get("type"))?.as_str()?;
    if full(ty) != "minecraft:random_chance"
        || o.keys()
            .any(|k| !matches!(k.as_str(), "condition" | "type" | "chance"))
    {
        return None;
    }
    let chance = o.get("chance")?.as_f64()? as f32;
    Some(draw() < chance)
}

pub(crate) fn condition_leaf(v: &Value, ctx: &Entities, w: &dyn World) -> bool {
    match v {
        Value::Object(o) if o.contains_key("condition") || o.contains_key("type") => {
            let ty = o
                .get("condition")
                .or_else(|| o.get("type"))
                .and_then(Value::as_str)
                .unwrap_or("");
            condition_leaf_typed(&full(ty), v, ctx, w)
        }
        // An inline entity predicate (old-style).
        Value::Object(_) => ctx.this.is_some_and(|e| entity(v, e, w, ctx.origin)),
        // A named predicate reference: its loaded definition, walked like any other.
        Value::String(id) => w
            .predicate(&full(id))
            .is_some_and(|v| conditions_with(v, ctx, &mut |v, ctx| condition_leaf(v, ctx, w))),
        _ => false,
    }
}

fn condition_leaf_typed(kind: &str, v: &Value, ctx: &Entities, w: &dyn World) -> bool {
    match kind {
        // EntityHasScoreCondition.test/hasScore: missing objective or
        // score fails; this bounded path supports constant integer ranges.
        "minecraft:entity_scores" => {
            let scores = ctx
                .entity(v["entity"].as_str().unwrap_or("this"))
                .and_then(|e| e.scores.as_ref());
            v["scores"].as_object().is_some_and(|tests| {
                scores.is_some_and(|scores| {
                    tests.iter().all(|(objective, range)| {
                        // Do not treat unsupported number providers as
                        // absent min/max bounds in the shared range helper.
                        let numeric = range.as_i64().is_some()
                            || range.as_object().is_some_and(|bounds| {
                                bounds.iter().all(|(key, value)| {
                                    matches!(key.as_str(), "min" | "max")
                                        && value.as_i64().is_some()
                                })
                            });
                        numeric
                            && scores
                                .get(objective)
                                .is_some_and(|score| range_i(range, i64::from(*score)))
                    })
                })
            })
        }
        "minecraft:entity_properties" => ctx
            .entity(v["entity"].as_str().unwrap_or("this"))
            .is_some_and(|e| entity(&v["predicate"], e, w, ctx.origin)),
        "minecraft:location_check" => location_check(v, None, ctx.origin, w),
        "minecraft:match_block" => ctx.event_block.is_some_and(|event| {
            let block = event.state;
            id_matches(&v["blocks"], "block", &block.name, w)
                && block_properties_match(&v["state"], &block.name, |k| block.properties.get(k), w)
                && block_entity_matches(&v["nbt"], || {
                    event.block_entity.and_then(|pos| w.block_entity_nbt(pos))
                })
        }),
        "minecraft:block_state_property" => ctx.event_block.is_some_and(|event| {
            let block = event.state;
            id_matches(&v["block"], "block", &block.name, w)
                && block_properties_match(
                    &v["properties"],
                    &block.name,
                    |k| block.properties.get(k),
                    w,
                )
        }),
        "minecraft:match_tool" => ctx.tool.is_some_and(|t| item(&v["predicate"], t, w)),
        "minecraft:weather_check" => {
            // WeatherCheck.test: absent fields impose no constraint.
            let (rain, thunder) = w.weather();
            v["raining"].as_bool().is_none_or(|r| r == rain)
                && v["thundering"].as_bool().is_none_or(|t| t == thunder)
        }
        _ => false,
    }
}

/// One node of `TreeNodePosition`, the Walker layout of a display tree.
struct Place {
    adv: usize,
    parent: Option<usize>,
    previous: Option<usize>,
    child_index: i32,
    children: Vec<usize>,
    ancestor: usize,
    thread: Option<usize>,
    x: i32,
    y: f32,
    modifier: f32,
    change: f32,
    shift: f32,
}
struct Layout<'a> {
    tree: &'a Tree,
    kids: &'a [Vec<usize>],
    nodes: Vec<Place>,
}
impl Layout<'_> {
    fn build(
        &mut self,
        adv: usize,
        parent: Option<usize>,
        previous: Option<usize>,
        child_index: i32,
        depth: i32,
    ) -> usize {
        let me = self.nodes.len();
        self.nodes.push(Place {
            adv,
            parent,
            previous,
            child_index,
            children: Vec::new(),
            ancestor: me,
            thread: None,
            x: depth,
            y: -1.0,
            modifier: 0.0,
            change: 0.0,
            shift: 0.0,
        });
        let mut prev = None;
        for &c in &self.kids[adv] {
            prev = self.add_child(me, c, prev);
        }
        me
    }
    fn add_child(&mut self, me: usize, adv: usize, mut prev: Option<usize>) -> Option<usize> {
        if self.tree.list[adv].display.is_some() {
            let index = self.nodes[me].children.len() as i32 + 1;
            let depth = self.nodes[me].x + 1;
            let c = self.build(adv, Some(me), prev, index, depth);
            self.nodes[me].children.push(c);
            Some(c)
        } else {
            for &g in &self.kids[adv] {
                prev = self.add_child(me, g, prev);
            }
            prev
        }
    }
    fn first_walk(&mut self, v: usize) {
        let children = self.nodes[v].children.clone();
        let previous = self.nodes[v].previous;
        if children.is_empty() {
            self.nodes[v].y = previous.map_or(0.0, |p| self.nodes[p].y + 1.0);
            return;
        }
        let mut default_ancestor: Option<usize> = None;
        for &c in &children {
            self.first_walk(c);
            default_ancestor = Some(self.apportion(c, default_ancestor.unwrap_or(c)));
        }
        self.execute_shifts(v);
        let mid = (self.nodes[children[0]].y + self.nodes[children[children.len() - 1]].y) / 2.0;
        if let Some(p) = previous {
            self.nodes[v].y = self.nodes[p].y + 1.0;
            self.nodes[v].modifier = self.nodes[v].y - mid;
        } else {
            self.nodes[v].y = mid;
        }
    }
    fn second_walk(&mut self, v: usize, mod_sum: f32, depth: i32, mut min: f32) -> f32 {
        self.nodes[v].y += mod_sum;
        self.nodes[v].x = depth;
        min = min.min(self.nodes[v].y);
        let m = self.nodes[v].modifier;
        for c in self.nodes[v].children.clone() {
            min = self.second_walk(c, mod_sum + m, depth + 1, min);
        }
        min
    }
    fn third_walk(&mut self, v: usize, offset: f32) {
        self.nodes[v].y += offset;
        for c in self.nodes[v].children.clone() {
            self.third_walk(c, offset);
        }
    }
    fn execute_shifts(&mut self, v: usize) {
        let (mut shift, mut change) = (0.0, 0.0);
        for c in self.nodes[v].children.clone().into_iter().rev() {
            let n = &mut self.nodes[c];
            n.y += shift;
            n.modifier += shift;
            change += n.change;
            shift += n.shift + change;
        }
    }
    fn previous_or_thread(&self, v: usize) -> Option<usize> {
        self.nodes[v]
            .thread
            .or_else(|| self.nodes[v].children.first().copied())
    }
    fn next_or_thread(&self, v: usize) -> Option<usize> {
        self.nodes[v]
            .thread
            .or_else(|| self.nodes[v].children.last().copied())
    }
    fn apportion(&mut self, v: usize, mut default_ancestor: usize) -> usize {
        let Some(previous) = self.nodes[v].previous else {
            return default_ancestor;
        };
        let parent = self.nodes[v].parent.unwrap_or(v);
        let (mut vir, mut vor, mut vil) = (v, v, previous);
        let mut vol = self.nodes[parent].children[0];
        let mut sir = self.nodes[v].modifier;
        let mut sor = sir;
        let mut sil = self.nodes[vil].modifier;
        let mut sol = self.nodes[vol].modifier;
        while let (Some(l), Some(r)) = (self.next_or_thread(vil), self.previous_or_thread(vir)) {
            vil = l;
            vir = r;
            vol = self.previous_or_thread(vol).unwrap_or(vol);
            vor = self.next_or_thread(vor).unwrap_or(vor);
            self.nodes[vor].ancestor = v;
            let shift = self.nodes[vil].y + sil - (self.nodes[vir].y + sir) + 1.0;
            if shift > 0.0 {
                let a = self.ancestor_of(vil, v, default_ancestor);
                self.move_subtree(a, v, shift);
                sir += shift;
                sor += shift;
            }
            sil += self.nodes[vil].modifier;
            sir += self.nodes[vir].modifier;
            sol += self.nodes[vol].modifier;
            sor += self.nodes[vor].modifier;
        }
        if let Some(l) = self.next_or_thread(vil)
            && self.next_or_thread(vor).is_none()
        {
            self.nodes[vor].thread = Some(l);
            self.nodes[vor].modifier += sil - sor;
        } else {
            if let Some(r) = self.previous_or_thread(vir)
                && self.previous_or_thread(vol).is_none()
            {
                self.nodes[vol].thread = Some(r);
                self.nodes[vol].modifier += sir - sol;
            }
            default_ancestor = v;
        }
        default_ancestor
    }
    fn move_subtree(&mut self, me: usize, right: usize, shift: f32) {
        let subtrees = (self.nodes[right].child_index - self.nodes[me].child_index) as f32;
        if subtrees != 0.0 {
            self.nodes[right].change -= shift / subtrees;
            self.nodes[me].change += shift / subtrees;
        }
        let r = &mut self.nodes[right];
        r.shift += shift;
        r.y += shift;
        r.modifier += shift;
    }
    fn ancestor_of(&self, me: usize, other: usize, default_ancestor: usize) -> usize {
        let a = self.nodes[me].ancestor;
        let siblings = self.nodes[other]
            .parent
            .map(|p| &self.nodes[p].children[..])
            .unwrap_or(&[]);
        if siblings.contains(&a) {
            a
        } else {
            default_ancestor
        }
    }
}
impl Tree {
    /// Each advancement's children in `AdvancementTree.addAll` order: the
    /// sorted list, a parent listed after its child inserting it a pass later.
    pub fn children(&self) -> Vec<Vec<usize>> {
        let mut kids = vec![Vec::new(); self.list.len()];
        let mut inserted = vec![false; self.list.len()];
        let mut pending: Vec<usize> = (0..self.list.len()).collect();
        while !pending.is_empty() {
            let before = pending.len();
            pending.retain(|&i| {
                let parent = match &self.list[i].parent {
                    None => None,
                    Some(p) => match self.find_id(p) {
                        Some(p) if inserted[p] => Some(p),
                        _ => return true,
                    },
                };
                if let Some(p) = parent {
                    kids[p].push(i);
                }
                inserted[i] = true;
                false
            });
            if pending.len() == before {
                break;
            }
        }
        kids
    }
    /// `AdvancementVisibilityEvaluator`: done advancements, their
    /// ancestors, and unhidden ones within two levels of a done one.
    pub fn visible(&self, kids: &[Vec<usize>], done: impl Fn(usize) -> bool) -> Vec<bool> {
        #[derive(Clone, Copy, PartialEq)]
        enum Rule {
            Show,
            Hide,
            Same,
        }
        fn walk(
            tree: &Tree,
            kids: &[Vec<usize>],
            done: &dyn Fn(usize) -> bool,
            i: usize,
            stack: &mut Vec<Rule>,
            out: &mut [bool],
        ) -> bool {
            let me = done(i);
            let rule = match &tree.list[i].display {
                None => Rule::Hide,
                Some(_) if me => Rule::Show,
                Some(d) if d.hidden => Rule::Hide,
                Some(_) => Rule::Same,
            };
            let mut any = me;
            stack.push(rule);
            for &c in &kids[i] {
                any |= walk(tree, kids, done, c, stack, out);
            }
            let near = stack
                .iter()
                .rev()
                .take(3)
                .find(|r| **r != Rule::Same)
                .is_some_and(|r| *r == Rule::Show);
            stack.pop();
            out[i] = any || near;
            any
        }
        let mut out = vec![false; self.list.len()];
        for (i, a) in self.list.iter().enumerate() {
            if a.parent.is_none() {
                let mut stack = vec![Rule::Same; 3];
                walk(self, kids, &done, i, &mut stack, &mut out);
            }
        }
        out
    }
    /// `AdvancementTree.repositionNodes`: (column, row) of every displayed
    /// advancement under a displayed root.
    pub fn layout(&self) -> Vec<Option<(i32, f32)>> {
        let kids = self.children();
        let mut out = vec![None; self.list.len()];
        for (i, a) in self.list.iter().enumerate() {
            if a.parent.is_some() || a.display.is_none() {
                continue;
            }
            let mut l = Layout {
                tree: self,
                kids: &kids,
                nodes: Vec::new(),
            };
            let root = l.build(i, None, None, 1, 0);
            l.first_walk(root);
            let y = l.nodes[root].y;
            let min = l.second_walk(root, 0.0, 0, y);
            if min < 0.0 {
                l.third_walk(root, -min);
            }
            for n in &l.nodes {
                out[n.adv] = Some((n.x, n.y));
            }
        }
        out
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use sunrise_world::loot::default_generation;
    #[test]
    fn conditional_advancements_select_before_filtering_and_cache_by_inventory() {
        let data = std::env::temp_dir().join(format!(
            "sunrise-advancement-conditions-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&data);
        std::fs::create_dir_all(data.join("demo/advancement")).unwrap();
        let plain = json!({"criteria":{"never":{"trigger":"minecraft:impossible"}}});
        let mut conditional = plain.clone();
        conditional["neoforge:conditions"] =
            json!([{"type":"neoforge:mod_loaded","modid":"provider"}]);
        std::fs::write(
            data.join("demo/advancement/entry.json"),
            conditional.to_string(),
        )
        .unwrap();
        let enabled = sunrise_world::conditions::LoadConditions::new(["provider"]);
        let off = Tree::shared(
            &data,
            &sunrise_world::loot::PackOverlay::NONE,
            default_generation(),
            &data::NoSources,
        );
        let on_overlay = sunrise_world::loot::PackOverlay {
            conditions: &enabled,
            ..sunrise_world::loot::PackOverlay::default()
        };
        let on = Tree::shared(&data, &on_overlay, default_generation(), &data::NoSources);
        assert!(off.get("demo:entry").is_none());
        assert!(on.get("demo:entry").is_some());
        assert!(!Arc::ptr_eq(&off, &on));
        assert!(Arc::ptr_eq(
            &on,
            &Tree::shared(&data, &on_overlay, default_generation(), &data::NoSources)
        ));
        let files = [(
            "advancement/demo:entry".into(),
            vec![
                plain.to_string().into_bytes(),
                json!({"neoforge:conditions":[{"type":"unsupported"}]})
                    .to_string()
                    .into_bytes(),
            ],
        )];
        let overridden = Tree::shared(
            &data,
            &sunrise_world::loot::PackOverlay {
                files: &files,
                ..on_overlay
            },
            default_generation(),
            &data::NoSources,
        );
        assert!(overridden.get("demo:entry").is_none());
        std::fs::remove_dir_all(data).unwrap();
    }

    #[test]
    fn advancement_reward_function_is_optional_and_namespaced() {
        for (raw, expected) in [
            ("parity:reward", "parity:reward"),
            ("reward", "minecraft:reward"),
        ] {
            let input = serde_json::json!({
                "criteria": {"never": {"trigger": "minecraft:impossible"}},
                "rewards": {"function": raw, "experience": 7, "recipes": ["minecraft:bread"]}
            });
            let advancement = parse("parity:test", &input).unwrap();
            assert_eq!(advancement.rewards.function.as_deref(), Some(expected));
            assert_eq!(advancement.rewards.experience, 7);
            assert_eq!(advancement.rewards.recipes, ["minecraft:bread"]);
        }
        let without = parse(
            "parity:empty",
            &serde_json::json!({
                "criteria": {"never": {"trigger": "minecraft:impossible"}}
            }),
        )
        .unwrap();
        assert!(without.rewards.function.is_none());
    }
    /// The criteria an inventory change and a recipe unlock test, on vanilla's tree:
    /// `cargo test -p sunrise-client --lib -- --ignored --nocapture index_on_vanilla_tree`
    /// with SUNRISE_TEST_RESOURCES set to the prepared resources.
    #[test]
    #[ignore = "daily"]
    fn index_on_vanilla_tree() {
        let root = std::path::PathBuf::from(
            std::env::var_os("SUNRISE_TEST_RESOURCES").expect("SUNRISE_TEST_RESOURCES"),
        );
        let data = root.join("data");
        let t = std::time::Instant::now();
        let tree = Tree::load(&data, default_generation(), &data::NoSources);
        let load = t.elapsed();
        let tags = data.join("minecraft/tags/item");
        let tag_items: HashMap<String, Vec<String>> = std::fs::read_dir(&tags)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| {
                let v: Value =
                    serde_json::from_str(&std::fs::read_to_string(e.path()).ok()?).ok()?;
                let name = format!("minecraft:{}", e.path().file_stem()?.to_string_lossy());
                let values = v["values"]
                    .as_array()?
                    .iter()
                    .filter_map(|x| x.as_str().map(str::to_owned));
                Some((name, values.collect()))
            })
            .collect();
        let t = std::time::Instant::now();
        let index = InventoryIndex::build(&tree, |tag| {
            tag_items
                .get(tag)
                .map(|v| v.iter().map(String::as_str).collect())
                .unwrap_or_default()
        });
        let build = t.elapsed();
        let all = tree
            .by_trigger
            .get("minecraft:inventory_changed")
            .map_or(0, Vec::len);
        let held = [
            "minecraft:iron_ingot",
            "minecraft:oak_log",
            "minecraft:cobblestone",
            "minecraft:diamond_pickaxe",
            "minecraft:bread",
            "minecraft:torch",
            "minecraft:oak_planks",
            "minecraft:stick",
            "minecraft:coal",
        ];
        let t = std::time::Instant::now();
        let mut candidates = 0;
        for _ in 0..1000 {
            candidates = index.candidates(held).len();
        }
        let per_change = t.elapsed() / 1000;
        let recipes = tree
            .by_trigger
            .get("minecraft:recipe_unlocked")
            .map_or(0, Vec::len);
        let per_recipe = tree.recipe_criteria("minecraft:iron_pickaxe").len();
        eprintln!(
            "tree {load:?}; inventory_changed: {all} criteria, index built in {build:?}, \
             a 9-stack inventory tests {candidates} (looked up in {per_change:?}); \
             recipe_unlocked: {recipes} criteria, iron_pickaxe tests {per_recipe}"
        );
        assert!(candidates < all / 10);
    }
    struct Flat;
    impl World for Flat {
        fn is_loaded(&self, _: [i32; 3]) -> bool {
            true
        }
        fn dimension(&self) -> &str {
            "minecraft:overworld"
        }
        fn weather(&self) -> (bool, bool) {
            (false, false)
        }
        fn biome(&self, _: [i32; 3]) -> String {
            "minecraft:plains".into()
        }
        fn structures(&self, _: [i32; 3]) -> Vec<String> {
            vec!["minecraft:village_plains".into()]
        }
        fn block(&self, _: [i32; 3]) -> (String, BTreeMap<String, String>) {
            ("minecraft:stone".into(), BTreeMap::new())
        }
        fn fluid(&self, _: [i32; 3]) -> Option<String> {
            None
        }
        fn can_see_sky(&self, _: [i32; 3]) -> bool {
            true
        }
        fn light(&self, _: [i32; 3]) -> i32 {
            15
        }
        fn smokey(&self, _: [i32; 3]) -> bool {
            false
        }
        fn in_tag(&self, registry: &str, tag: &str, id: &str) -> bool {
            (registry == "entity_type" && tag == "c:creepers" && id == "minecraft:creeper")
                || (registry == "entity_type"
                    && tag == "minecraft:skeletons"
                    && id == "minecraft:skeleton")
                || (tag == "minecraft:stone_tool_materials" && id == "minecraft:cobblestone")
                || (tag == "minecraft:sulfur_cube_archetype/explosive" && id == "minecraft:tnt")
                || (tag == "minecraft:is_projectile"
                    && matches!(id, "minecraft:fireball" | "minecraft:arrow"))
        }
    }
    /// `EntityTypePredicate.test`: validate and match ids, lists, `#tag`s, leading colons, and errors.
    #[test]
    fn an_entity_type_predicate_matches_an_id_a_list_and_a_tag() {
        let w = Flat;
        assert_eq!(
            entity_type(&serde_json::json!("#c:creepers"), "minecraft:creeper", &w),
            Ok(true)
        );
        assert_eq!(
            entity_type(&serde_json::json!("#c:creepers"), "minecraft:pig", &w),
            Ok(false)
        );
        assert_eq!(
            entity_type(&serde_json::json!("#:skeletons"), "minecraft:skeleton", &w),
            Ok(true)
        );
        assert_eq!(
            entity_type(&serde_json::json!("#:skeletons"), "minecraft:pig", &w),
            Ok(false)
        );
        assert_eq!(
            entity_type(&serde_json::json!("#skeletons"), "minecraft:skeleton", &w),
            Ok(true)
        );
        assert_eq!(
            entity_type(
                &serde_json::json!(["minecraft:pig", ":creeper"]),
                "minecraft:pig",
                &w
            ),
            Ok(true)
        );
        assert_eq!(
            entity_type(
                &serde_json::json!(["minecraft:pig", ":creeper"]),
                "minecraft:creeper",
                &w
            ),
            Ok(true)
        );
        assert_eq!(
            entity_type(
                &serde_json::json!(["minecraft:pig"]),
                "minecraft:creeper",
                &w
            ),
            Ok(false)
        );
        assert_eq!(
            entity_type(&serde_json::json!([]), "minecraft:pig", &w),
            Ok(false)
        );
        assert_eq!(
            entity_type(&serde_json::json!("creeper"), "minecraft:creeper", &w),
            Ok(true)
        );
        assert_eq!(
            entity_type(&serde_json::json!(":pig"), "minecraft:pig", &w),
            Ok(true)
        );
        assert_eq!(
            entity_type(&serde_json::json!(":pig"), "minecraft:creeper", &w),
            Ok(false)
        );
        for bad in [
            Value::Null,
            serde_json::json!(3),
            serde_json::json!(true),
            serde_json::json!({}),
        ] {
            assert_eq!(
                entity_type(&bad, "minecraft:pig", &w),
                Err(EntityTypePredicateError::ExpectedHolderSet),
                "{bad}"
            );
        }
        for bad in [
            serde_json::json!([null]),
            serde_json::json!(["minecraft:pig", 3]),
            serde_json::json!([["minecraft:pig"]]),
        ] {
            assert_eq!(
                entity_type(&bad, "minecraft:pig", &w),
                Err(EntityTypePredicateError::ExpectedIdInList),
                "{bad}"
            );
        }
        for bad in [
            serde_json::json!(["#c:creepers"]),
            serde_json::json!(["minecraft:pig", "#c:creepers"]),
        ] {
            assert_eq!(
                entity_type(&bad, "minecraft:pig", &w),
                Err(EntityTypePredicateError::TagInList("#c:creepers".into())),
                "{bad}"
            );
        }
        for raw in ["", ":", "minecraft:", "Pig", "a:b:c", "..:pig", "a/b:pig"] {
            assert_eq!(
                entity_type(&serde_json::json!(raw), "minecraft:pig", &w),
                Err(EntityTypePredicateError::InvalidIdentifier(raw.into())),
                "{raw}"
            );
            assert_eq!(
                entity_type(
                    &serde_json::json!(["minecraft:pig", raw]),
                    "minecraft:pig",
                    &w
                ),
                Err(EntityTypePredicateError::InvalidIdentifier(raw.into())),
                "list {raw}"
            );
            assert_eq!(
                entity_type(&serde_json::json!(format!("#{raw}")), "minecraft:pig", &w),
                Err(EntityTypePredicateError::InvalidIdentifier(raw.into())),
                "tag #{raw}"
            );
        }
        assert_eq!(
            entity_type(&serde_json::json!("##skeletons"), "minecraft:skeleton", &w),
            Err(EntityTypePredicateError::InvalidIdentifier(
                "#skeletons".into()
            ))
        );
    }
    /// `BlockPredicate.matchesBlockEntity`: an `nbt` test needs a block
    /// entity whose `saveWithFullMetadata` contains the pattern
    /// (`NbtPredicate.matches`), so it never matches a plain block.
    #[test]
    fn a_block_predicates_nbt_needs_the_block_entitys_data() {
        let w = Flat;
        let stone = serde_json::json!({"blocks": "minecraft:stone", "nbt": "{}"});
        assert!(!block(&stone, [0, 0, 0], &w), "stone has no block entity");
        assert!(block(
            &serde_json::json!({"blocks": "minecraft:stone"}),
            [0, 0, 0],
            &w
        ));
        /// An unpowered beacon: its saved data has `Levels:0`.
        struct Beacon;
        impl World for Beacon {
            fn is_loaded(&self, _: [i32; 3]) -> bool {
                true
            }
            fn dimension(&self) -> &str {
                Flat.dimension()
            }
            fn weather(&self) -> (bool, bool) {
                Flat.weather()
            }
            fn biome(&self, p: [i32; 3]) -> String {
                Flat.biome(p)
            }
            fn structures(&self, p: [i32; 3]) -> Vec<String> {
                Flat.structures(p)
            }
            fn block(&self, _: [i32; 3]) -> (String, BTreeMap<String, String>) {
                ("minecraft:beacon".into(), BTreeMap::new())
            }
            fn fluid(&self, _: [i32; 3]) -> Option<String> {
                None
            }
            fn can_see_sky(&self, _: [i32; 3]) -> bool {
                true
            }
            fn light(&self, _: [i32; 3]) -> i32 {
                15
            }
            fn smokey(&self, _: [i32; 3]) -> bool {
                false
            }
            fn in_tag(&self, _: &str, _: &str, _: &str) -> bool {
                false
            }
            fn block_entity_nbt(&self, _: [i32; 3]) -> Option<sunrise_core::nbt::Tag> {
                sunrise_core::nbt::parse_snbt(r#"{id:"minecraft:beacon",x:0,y:0,z:0,Levels:0}"#)
                    .ok()
                    .map(|(t, _)| t)
            }
        }
        let beacon = |nbt: &str| serde_json::json!({"blocks": "minecraft:beacon", "nbt": nbt});
        assert!(block(&beacon("{Levels:0}"), [0, 0, 0], &Beacon));
        assert!(block(&beacon("{}"), [0, 0, 0], &Beacon));
        assert!(!block(&beacon("{Levels:4}"), [0, 0, 0], &Beacon));
        assert!(
            !block(&beacon("{Levels:0b}"), [0, 0, 0], &Beacon),
            "an int, not a byte"
        );
    }
    #[test]
    fn weather_conditions_leave_absent_fields_unconstrained_and_compose() {
        let ctx = Entities {
            this: None,
            origin: [0.0; 3],
            tool: None,
            event_block: None,
            target: None,
            interacting: None,
        };
        for (mut predicate, expected) in [
            (serde_json::json!({}), true),
            (serde_json::json!({"raining": false}), true),
            (serde_json::json!({"raining": true}), false),
            (serde_json::json!({"thundering": false}), true),
            (serde_json::json!({"thundering": true}), false),
            (
                serde_json::json!({"raining": false, "thundering": false}),
                true,
            ),
            (
                serde_json::json!({"raining": false, "thundering": true}),
                false,
            ),
        ] {
            predicate["type"] = "minecraft:weather_check".into();
            assert_eq!(conditions(&predicate, &ctx, &Flat), expected, "{predicate}");
        }
        let dry = serde_json::json!({"type": "minecraft:weather_check", "raining": false});
        let wet = serde_json::json!({"type": "minecraft:inverted", "term": dry});
        assert!(!conditions(&wet, &ctx, &Flat));
        assert!(conditions(
            &serde_json::json!({"type": "minecraft:all_of", "terms": [dry]}),
            &ctx,
            &Flat
        ));
        assert!(!conditions(
            &serde_json::json!({"type": "minecraft:any_of", "terms": [wet]}),
            &ctx,
            &Flat
        ));
    }
    /// A `recipe_crafted` criterion names `minecraft:x`; the craft hands
    /// the recipe book and the trigger the same whole id (`award_crafted`
    /// qualifies). The bare name the crafting copy uses never matched —
    /// the second half of #7186.
    #[test]
    fn a_recipe_crafted_criterion_matches_the_whole_id_only() {
        let w = Flat;
        let criterion = serde_json::json!({"recipes": "minecraft:folder_recipe"});
        assert!(
            !id_matches(&criterion["recipes"], "recipe", "folder_recipe", &w),
            "the crafting copy's bare name never matched the criterion"
        );
        assert!(
            id_matches(
                &criterion["recipes"],
                "recipe",
                &crate::crafting::qualified("folder_recipe"),
                &w
            ),
            "the whole id award_crafted passes matches"
        );
    }
    /// `LockCode.canUnlock` for a chest with
    /// `lock:{items:"minecraft:gold_ingot"}`: a gold ingot opens it, an empty
    /// hand or another item does not, and a spectator always does.
    #[test]
    fn a_lock_takes_its_item_and_any_spectator() {
        let lock = serde_json::json!({"items": "minecraft:gold_ingot"});
        let gold = ItemView {
            id: "minecraft:gold_ingot".into(),
            count: 1,
            ..Default::default()
        };
        let stick = ItemView {
            id: "minecraft:stick".into(),
            count: 1,
            ..Default::default()
        };
        assert!(can_unlock(&lock, false, Some(&gold), &Flat));
        assert!(!can_unlock(&lock, false, Some(&stick), &Flat));
        assert!(!can_unlock(&lock, false, None, &Flat));
        assert!(can_unlock(&lock, true, None, &Flat));
        assert!(can_unlock(&lock, true, Some(&stick), &Flat));
        // `LockCode.NO_LOCK` is the empty predicate: it takes any stack, and
        // `unlocksWith(EMPTY)` too.
        let none = serde_json::json!({});
        assert!(can_unlock(&none, false, None, &Flat));
    }
    /// `custom_data` is written as SNBT or as a JSON object.
    #[test]
    fn custom_data_predicate_reads_an_object_pattern() {
        let view = |snbt: &str| {
            let patch = sunrise_core::nbt::parse_snbt(snbt).unwrap().0;
            let mut stack = crate::items::ItemStack::new("minecraft:stick", 1);
            (stack.damage, stack.extra) = crate::item_data::decode_components(Some(&patch));
            ItemView {
                id: "minecraft:stick".into(),
                count: 1,
                stack: Some(stack),
                ..Default::default()
            }
        };
        let predicate = serde_json::json!({"predicates": {"custom_data": {"marked": 1}}});
        assert!(!item(&predicate, &view("{}"), &Flat));
        assert!(!item(
            &predicate,
            &view(r#"{"minecraft:custom_data":{marked:2b}}"#),
            &Flat
        ));
        assert!(item(
            &predicate,
            &view(r#"{"minecraft:custom_data":{marked:1b}}"#),
            &Flat
        ));
    }
    /// A stack's view is built only for a predicate that reads its components.
    #[test]
    fn a_deferred_view_is_built_only_to_read_components() {
        let held = ItemView {
            id: "minecraft:stick".into(),
            count: 2,
            stack: Some(crate::items::ItemStack::new("minecraft:stick", 2)),
            ..Default::default()
        };
        let built = std::cell::Cell::new(0);
        let test = |predicate: serde_json::Value| {
            let view = || {
                built.set(built.get() + 1);
                &held
            };
            item_deferred(&predicate, "minecraft:stick", 2, view, &Flat)
        };
        let reading = serde_json::json!({"components": {"damage": 1}});
        assert!(test(
            serde_json::json!({"items": "minecraft:stick", "count": 2})
        ));
        assert!(!test(
            serde_json::json!({"items": "minecraft:apple", "components": {"damage": 1}})
        ));
        assert!(!test(
            serde_json::json!({"count": 3, "components": {"damage": 1}})
        ));
        assert_eq!(built.get(), 0);
        assert!(!test(reading));
        assert_eq!(built.get(), 1);
    }
    /// `DamagePredicate`: `durability` is `max_damage` less `damage`.
    #[test]
    fn damage_predicate_reads_both_bounds() {
        let snbt = r#"{"minecraft:damage":3,"minecraft:max_damage":10}"#;
        let patch = sunrise_core::nbt::parse_snbt(snbt).unwrap().0;
        let mut held = crate::items::ItemStack::new("minecraft:iron_sword", 1);
        (held.damage, held.extra) = crate::item_data::decode_components(Some(&patch));
        let sword = ItemView {
            id: "minecraft:iron_sword".into(),
            count: 1,
            damage: 3,
            stack: Some(held),
            ..Default::default()
        };
        let patch = sunrise_core::nbt::parse_snbt(r#"{"minecraft:max_damage":10L}"#);
        let mut wide = sword.clone();
        let held = wide.stack.as_mut().unwrap();
        (held.damage, held.extra) = crate::item_data::decode_components(Some(&patch.unwrap().0));
        held.damage = 3;
        let seven = serde_json::json!({"predicates": {"damage": {"durability": 7}}});
        assert!(item(&seven, &wide, &Flat), "a long max_damage is a number");
        for (bounds, expected) in [
            (serde_json::json!({"durability": 7, "damage": 3}), true),
            (serde_json::json!({"durability": 10}), false),
            (serde_json::json!({"durability": {"max": 6}}), false),
        ] {
            let predicate = serde_json::json!({"predicates": {"damage": bounds}});
            assert_eq!(item(&predicate, &sword, &Flat), expected, "{predicate}");
        }
    }
    /// `ItemPredicate`'s `components` and `predicates` are keyed by registry
    /// ids, so a key without a namespace is a `minecraft:` one. An unread key
    /// used to be skipped, which let every stack pass.
    #[test]
    fn item_predicate_reads_bare_component_keys() {
        let potion = ItemView {
            id: "minecraft:potion".into(),
            count: 1,
            potion: Some("minecraft:swiftness".into()),
            stack: Some(
                crate::items::ItemStack::new("minecraft:potion", 1)
                    .with_potion("minecraft:swiftness"),
            ),
            ..Default::default()
        };
        let mut held = crate::items::ItemStack::new("minecraft:iron_sword", 1);
        held.damage = 3;
        held.enchant("minecraft:sharpness", 2);
        let sword = ItemView {
            id: "minecraft:iron_sword".into(),
            count: 1,
            damage: 3,
            enchantments: vec![("minecraft:sharpness".into(), 2)],
            stack: Some(held),
            ..Default::default()
        };
        let cases = [
            (
                serde_json::json!({"components": {"potion_contents": "minecraft:swiftness"}}),
                serde_json::json!({"components": {"potion_contents": "minecraft:healing"}}),
                &potion,
            ),
            (
                serde_json::json!({"components": {"damage": 3}}),
                serde_json::json!({"components": {"damage": 4}}),
                &sword,
            ),
            (
                serde_json::json!({"predicates": {"enchantments": [
                    {"enchantments": "sharpness", "levels": 2}
                ]}}),
                serde_json::json!({"predicates": {"enchantments": [
                    {"enchantments": "sharpness", "levels": {"min": 3}}
                ]}}),
                &sword,
            ),
            (
                serde_json::json!({"predicates": {"damage": {"damage": {"max": 3}}}}),
                serde_json::json!({"predicates": {"damage": {"damage": {"min": 4}}}}),
                &sword,
            ),
        ];
        for (yes, no, stack) in cases {
            assert!(item(&yes, stack, &Flat), "{yes} should match");
            assert!(!item(&no, stack, &Flat), "{no} should not match");
        }
        // The potion is a registry id too.
        let bare = serde_json::json!({"components": {"minecraft:potion_contents": "swiftness"}});
        assert!(item(&bare, &potion, &Flat));
    }
    /// `PassengerPredicate.matches`: ride_a_boat_with_a_goat's vehicle holds a goat.
    #[test]
    fn passenger_predicate_needs_a_matching_passenger() {
        let want = serde_json::json!({
            "minecraft:entity_type": "minecraft:oak_boat",
            "minecraft:passenger": {"minecraft:entity_type": "minecraft:goat"}
        });
        let entity = |kind: &str| EntityView {
            kind: kind.into(),
            ..Default::default()
        };
        let mut boat = entity("minecraft:oak_boat");
        assert!(!super::entity(&want, &boat, &Flat, [0.0; 3]));
        boat.passengers = vec![entity("minecraft:player")];
        assert!(!super::entity(&want, &boat, &Flat, [0.0; 3]));
        boat.passengers.push(entity("minecraft:goat"));
        assert!(super::entity(&want, &boat, &Flat, [0.0; 3]));
    }
    /// `EntityNbtPredicate.matches`: the entity's saved compound holds the
    /// pattern (`NbtUtils.compareNbt(…, true)`); without one it fails.
    #[test]
    fn an_entity_predicates_nbt_tests_the_saved_compound() {
        let snbt = |s: &str| sunrise_core::nbt::parse_snbt(s).unwrap().0;
        let view = |kind: &str, nbt: &str| EntityView {
            kind: kind.into(),
            nbt: Some(snbt(nbt)),
            ..Default::default()
        };
        let check = |v: serde_json::Value, e: &EntityView| super::entity(&v, e, &Flat, [0.0; 3]);
        let nbt = |s: &str| serde_json::json!({"minecraft:nbt": s});
        let axolotl = view("minecraft:axolotl", "{Variant:1,FromBucket:1b}");
        assert!(check(nbt("{Variant:1}"), &axolotl));
        assert!(check(nbt("{}"), &axolotl));
        assert!(!check(nbt("{Variant:0}"), &axolotl));
        assert!(
            !check(nbt("{FromBucket:1}"), &axolotl),
            "a byte, not an int"
        );
        let pig = serde_json::json!({"minecraft:entity_type": "minecraft:pig",
            "minecraft:nbt": "{Variant:1}"});
        assert!(
            !check(pig, &axolotl),
            "the other sub-predicates still apply"
        );
        let villager = view(
            "minecraft:villager",
            r#"{VillagerData:{level:2,profession:"minecraft:farmer",type:"minecraft:taiga"}}"#,
        );
        assert!(check(
            nbt(r#"{VillagerData:{profession:"minecraft:farmer"}}"#),
            &villager
        ));
        assert!(!check(
            nbt(r#"{VillagerData:{profession:"minecraft:librarian"}}"#),
            &villager
        ));
        let player = view(
            "minecraft:player",
            r#"{Inventory:[{Slot:0b,id:"minecraft:spyglass",count:1},{Slot:3b,id:"minecraft:stick",count:2}],SelectedItem:{id:"minecraft:spyglass",count:1}}"#,
        );
        assert!(check(
            nbt(r#"{Inventory:[{id:"minecraft:stick"}]}"#),
            &player
        ));
        assert!(!check(
            nbt(r#"{Inventory:[{id:"minecraft:stick",count:3}]}"#),
            &player
        ));
        assert!(
            !check(nbt("{Inventory:[]}"), &player),
            "an empty list wants an empty one"
        );
        assert!(check(
            nbt(r#"{SelectedItem:{id:"minecraft:spyglass"}}"#),
            &player
        ));
        let bare = EntityView {
            kind: "minecraft:axolotl".into(),
            ..Default::default()
        };
        assert!(!check(nbt("{}"), &bare), "no compound known");
        assert!(!check(nbt("{Variant:"), &axolotl), "unparsable");
        assert!(!check(serde_json::json!({"minecraft:nbt": 3}), &axolotl));
    }
    /// Return to Sender's `killing_blow`: only the ghast's own fireball, as a
    /// projectile, kills it for the advancement; a sword or an arrow does not.
    #[test]
    fn killing_blow_needs_the_fireball() {
        let blow = serde_json::json!({
            "direct_entity": {"minecraft:entity_type": "minecraft:fireball"},
            "tags": [{"expected": true, "id": "#minecraft:is_projectile"}]
        });
        let entity = |kind: &str| EntityView {
            kind: kind.into(),
            ..Default::default()
        };
        let player = entity("minecraft:player");
        let fireball = DamageView {
            kind: "minecraft:fireball".into(),
            direct: Some(entity("minecraft:fireball")),
            source: Some(player.clone()),
            ..Default::default()
        };
        assert!(damage_source(&blow, &fireball, &Flat, [0.0; 3]));
        let sword = DamageView {
            kind: "minecraft:player_attack".into(),
            direct: Some(player.clone()),
            source: Some(player.clone()),
            is_direct: true,
            ..Default::default()
        };
        assert!(!damage_source(&blow, &sword, &Flat, [0.0; 3]));
        let arrow = DamageView {
            kind: "minecraft:arrow".into(),
            direct: Some(entity("minecraft:arrow")),
            source: Some(player),
            ..Default::default()
        };
        assert!(!damage_source(&blow, &arrow, &Flat, [0.0; 3]));
        assert!(damage_source(&Value::Null, &sword, &Flat, [0.0; 3]));
    }
    fn mob(kind: &str) -> EntityView {
        EntityView {
            kind: kind.into(),
            ..Default::default()
        }
    }
    /// `TeamPredicate.matches`: the effective team's name, exactly.
    #[test]
    fn team_predicate_needs_the_exact_team_name() {
        let team = |v: &str| serde_json::json!({ v: "audit_team" });
        let member = EntityView {
            team: Some("audit_team".into()),
            ..mob("minecraft:zombie")
        };
        for key in ["team", "minecraft:team"] {
            assert!(entity(&team(key), &member, &Flat, [0.0; 3]));
        }
        let other = EntityView {
            team: Some("Audit_Team".into()),
            ..mob("minecraft:zombie")
        };
        assert!(!entity(&team("team"), &other, &Flat, [0.0; 3]));
        assert!(!entity(
            &team("team"),
            &mob("minecraft:zombie"),
            &Flat,
            [0.0; 3]
        ));
    }
    /// `entity_killed_player` by a mob's melee hit: the mob is the killer and
    /// the blow's causing and direct entity.
    #[test]
    fn entity_killed_player_by_a_mob_names_the_mob() {
        let c = serde_json::json!({
            "entity": {"minecraft:entity_type": "minecraft:polar_bear"},
            "killing_blow": {"source_entity": {"minecraft:entity_type": "minecraft:polar_bear"}}
        });
        let me = mob("minecraft:player");
        let bear = mob("minecraft:polar_bear");
        let blow = recorded_blow("minecraft:mob_attack".into(), Some(bear.clone()), [0.0; 3]);
        assert!(blow.is_direct);
        assert_eq!(
            blow.direct.as_ref().map(|e| e.kind.as_str()),
            Some("minecraft:polar_bear")
        );
        assert!(killed(&c, &me, &bear, Some(&blow), &Flat));
        let panda = mob("minecraft:panda");
        let blow = recorded_blow("minecraft:mob_attack".into(), Some(panda.clone()), [0.0; 3]);
        assert!(!killed(&c, &me, &panda, Some(&blow), &Flat));
    }
    /// `entity_killed_player` by a skeleton's arrow: the shooter is the
    /// killer and the blow's causing entity, the arrow its direct one.
    #[test]
    fn entity_killed_player_by_an_arrow_names_the_shooter() {
        let c = serde_json::json!({
            "entity": {"minecraft:entity_type": "minecraft:skeleton"},
            "killing_blow": {
                "direct_entity": {"minecraft:entity_type": "minecraft:arrow"},
                "source_entity": {"minecraft:entity_type": "minecraft:skeleton"},
                "is_direct": false
            }
        });
        let me = mob("minecraft:player");
        let skeleton = mob("minecraft:skeleton");
        let blow = recorded_blow(
            "minecraft:arrow".into(),
            Some(skeleton.clone()),
            [1.0, 2.0, 3.0],
        );
        assert!(!blow.is_direct);
        assert_eq!(
            blow.direct.as_ref().map(|e| e.position),
            Some([1.0, 2.0, 3.0])
        );
        assert!(killed(&c, &me, &skeleton, Some(&blow), &Flat));
        // Shot point-blank, not with an arrow: the direct entity is the skeleton.
        let melee = recorded_blow(
            "minecraft:mob_attack".into(),
            Some(skeleton.clone()),
            [0.0; 3],
        );
        assert!(!killed(&c, &me, &skeleton, Some(&melee), &Flat));
    }
    /// A blow with no causing entity fails a `source_entity` test, and with
    /// no blow at all any `killing_blow` fails.
    #[test]
    fn a_blow_with_no_killer_fails_its_entity_tests() {
        let c = serde_json::json!({
            "killing_blow": {"source_entity": {"minecraft:entity_type": "minecraft:zombie"}}
        });
        let me = mob("minecraft:player");
        let zombie = mob("minecraft:zombie");
        let fall = recorded_blow("minecraft:fall".into(), None, [0.0; 3]);
        assert!(fall.direct.is_none() && fall.source.is_none());
        assert!(!killed(&c, &me, &zombie, Some(&fall), &Flat));
        assert!(!killed(&c, &me, &zombie, None, &Flat));
        assert!(killed(&serde_json::json!({}), &me, &zombie, None, &Flat));
    }
    #[test]
    fn uh_oh_accepts_either_tnt_event_only_for_adult_sulfur_cubes() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(
            "../../.local/sunrise-client/26.3/data/minecraft/advancement/husbandry/uh_oh.json",
        );
        if !path.exists() {
            return;
        }
        let json = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        let advancement = parse("minecraft:husbandry/uh_oh", &json).unwrap();
        assert_eq!(advancement.criteria.len(), 2);
        let player = EntityView {
            kind: "minecraft:player".into(),
            ..Default::default()
        };
        let mut target = EntityView {
            kind: "minecraft:sulfur_cube".into(),
            ..Default::default()
        };
        let mut stack = ItemView {
            id: "minecraft:tnt".into(),
            count: 1,
            ..Default::default()
        };
        for criterion in &advancement.criteria {
            assert!(item_entity(
                &criterion.conditions,
                &player,
                &target,
                &stack,
                &Flat
            ));
            let mut progress = Progress::default();
            progress.grant(&advancement.id, &criterion.name, "test");
            assert!(
                progress.done(&advancement),
                "either criterion must award Uh Oh"
            );
            target.baby = true;
            assert!(!item_entity(
                &criterion.conditions,
                &player,
                &target,
                &stack,
                &Flat
            ));
            target.baby = false;
            target.kind = "minecraft:pig".into();
            assert!(!item_entity(
                &criterion.conditions,
                &player,
                &target,
                &stack,
                &Flat
            ));
            target.kind = "minecraft:sulfur_cube".into();
            stack.id = "minecraft:stone".into();
            assert!(!item_entity(
                &criterion.conditions,
                &player,
                &target,
                &stack,
                &Flat
            ));
            stack.id = "minecraft:tnt".into();
        }
    }
    /// Only the criteria the held items could pass are tested; those that
    /// need no particular item always are.
    #[test]
    fn inventory_index_keeps_the_criteria_the_items_could_pass() {
        let criteria = [
            serde_json::json!({"items": [{"items": "minecraft:diamond"}]}),
            serde_json::json!({"items": [{"items": "#minecraft:planks"}]}),
            serde_json::json!({"items": [{"count": {"min": 2}}]}),
            serde_json::json!({"items": [{"count": 1}, {"items": ["minecraft:stick", "minecraft:apple"]}]}),
            serde_json::json!({"slots": {"empty": 0}}),
            serde_json::json!({"items": [{"items": "#minecraft:no_such_tag"}]}),
        ];
        let mut tree = Tree::default();
        for (i, conditions) in criteria.into_iter().enumerate() {
            tree.list.push(Advancement {
                id: format!("test:{i}"),
                parent: None,
                display: None,
                criteria: vec![Criterion {
                    name: "c".into(),
                    trigger: "minecraft:inventory_changed".into(),
                    conditions: LazyJson::new(&conditions),
                    player: None,
                }],
                requirements: vec![vec!["c".into()]],
                rewards: Rewards::default(),
            });
            tree.by_trigger
                .entry("minecraft:inventory_changed".into())
                .or_default()
                .push((i, 0));
        }
        let index = InventoryIndex::build(&tree, |tag| match tag {
            "minecraft:planks" => vec!["minecraft:oak_planks", "minecraft:birch_planks"],
            _ => Vec::new(),
        });
        let found = |held: &[&str]| -> Vec<usize> {
            index
                .candidates(held.iter().copied())
                .into_iter()
                .map(|(ai, _)| ai)
                .collect()
        };
        assert_eq!(found(&[]), [2, 4]);
        assert_eq!(found(&["minecraft:dirt"]), [2, 4]);
        assert_eq!(
            found(&["minecraft:oak_planks", "minecraft:diamond"]),
            [0, 1, 2, 4]
        );
        assert_eq!(found(&["minecraft:apple", "minecraft:apple"]), [2, 3, 4]);
    }
    /// A recipe unlocked tests only the criteria that name it.
    #[test]
    fn recipe_index_keeps_the_criteria_of_the_recipe() {
        let mut tree = Tree::default();
        for (i, conditions) in [
            serde_json::json!({"recipes": "minecraft:oak_planks"}),
            serde_json::json!({"recipes": "minecraft:stick"}),
            serde_json::json!({}),
            serde_json::json!({"recipes": "minecraft:oak_planks"}),
        ]
        .into_iter()
        .enumerate()
        {
            tree.list.push(Advancement {
                id: format!("test:{i}"),
                parent: None,
                display: None,
                criteria: vec![Criterion {
                    name: "c".into(),
                    trigger: "minecraft:recipe_unlocked".into(),
                    conditions: LazyJson::new(&conditions),
                    player: None,
                }],
                requirements: vec![vec!["c".into()]],
                rewards: Rewards::default(),
            });
            tree.by_trigger
                .entry("minecraft:recipe_unlocked".into())
                .or_default()
                .push((i, 0));
        }
        tree.index_recipes();
        assert_eq!(
            tree.recipe_criteria("minecraft:oak_planks"),
            [(0, 0), (2, 0), (3, 0)]
        );
        assert_eq!(tree.recipe_criteria("minecraft:stick"), [(1, 0), (2, 0)]);
        assert_eq!(tree.recipe_criteria("minecraft:torch"), [(2, 0)]);
    }
    #[test]
    fn bucket_axolotl_block_advancements_require_the_placed_block() {
        let state = sunrise_world::chunk::BlockState {
            name: "minecraft:stone".into(),
            properties: Default::default(),
        };
        let ctx = Entities {
            this: None,
            origin: [0.5; 3],
            tool: None,
            event_block: Some(BlockEvent {
                state: &state,
                block_entity: None,
            }),
            target: None,
            interacting: None,
        };
        let stone = serde_json::json!({"type":"minecraft:match_block","blocks":"minecraft:stone"});
        let wheat = serde_json::json!({"type":"minecraft:match_block","blocks":"minecraft:wheat"});
        assert!(conditions(&stone, &ctx, &Flat));
        assert!(!conditions(&wheat, &ctx, &Flat));
        let absent = Entities {
            event_block: None,
            ..ctx
        };
        assert!(!conditions(&stone, &absent, &Flat));
    }
    /// `LootContext.EntityTarget`: `entity_properties` and `entity_scores`
    /// select `target_entity` and `interacting_entity`, never `this` by default.
    #[test]
    fn entity_conditions_select_the_named_target() {
        let view = |kind: &str, score: i32| EntityView {
            kind: kind.into(),
            scores: Some([("points".to_owned(), score)].into()),
            ..Default::default()
        };
        let (source, target, actor) = (
            view("minecraft:player", 1),
            view("minecraft:cow", 2),
            view("minecraft:zombie", 3),
        );
        let ctx = Entities {
            this: Some(&source),
            origin: [0.0; 3],
            tool: None,
            event_block: None,
            target: Some(&target),
            interacting: Some(&actor),
        };
        let props = |who: &str, kind: &str| {
            serde_json::json!({"condition":"minecraft:entity_properties","entity":who,
                "predicate":{"minecraft:entity_type":kind}})
        };
        assert!(conditions(
            &props("target_entity", "minecraft:cow"),
            &ctx,
            &Flat
        ));
        assert!(!conditions(
            &props("target_entity", "minecraft:player"),
            &ctx,
            &Flat
        ));
        assert!(conditions(
            &props("interacting_entity", "minecraft:zombie"),
            &ctx,
            &Flat
        ));
        assert!(conditions(&props("this", "minecraft:player"), &ctx, &Flat));
        assert!(!conditions(
            &props("attacker", "minecraft:player"),
            &ctx,
            &Flat
        ));
        let score = |who: &str, n: i32| {
            serde_json::json!({"condition":"minecraft:entity_scores","entity":who,
                "scores":{"points":n}})
        };
        assert!(conditions(&score("target_entity", 2), &ctx, &Flat));
        assert!(conditions(&score("interacting_entity", 3), &ctx, &Flat));
        assert!(!conditions(&score("target_entity", 1), &ctx, &Flat));
    }
    /// Data pack ids, tags and registry keys written without a namespace are
    /// `minecraft:` ones (`Identifier.parse`), wherever a predicate reads one.
    #[test]
    fn bare_ids_and_tags_mean_minecraft() {
        let w = Flat;
        let player = EntityView {
            kind: "minecraft:player".into(),
            position: [0.5, 64.0, 0.5],
            effects: vec![("minecraft:speed".into(), 0, 100)],
            ..Default::default()
        };
        let stone = ItemView {
            id: "minecraft:cobblestone".into(),
            count: 1,
            ..Default::default()
        };
        let ctx = Entities {
            this: Some(&player),
            origin: player.position,
            tool: None,
            event_block: None,
            target: None,
            interacting: None,
        };
        let arrow = DamageView {
            kind: "minecraft:arrow".into(),
            ..Default::default()
        };
        let o = [0.0; 3];
        let j = |s: &str| serde_json::from_str::<Value>(s).unwrap();
        let cases = [
            (
                "item id",
                id_matches(&j(r#""cobblestone""#), "item", &stone.id, &w),
            ),
            (
                "item tag",
                id_matches(&j(r##""#stone_tool_materials""##), "item", &stone.id, &w),
            ),
            (
                "item list",
                id_matches(&j(r#"["dirt", "cobblestone"]"#), "item", &stone.id, &w),
            ),
            (
                "item predicate",
                item(&j(r#"{"items": "cobblestone"}"#), &stone, &w),
            ),
            (
                "dimension",
                location(&j(r#"{"dimension": "overworld"}"#), player.position, &w),
            ),
            (
                "biome",
                location(&j(r#"{"biomes": "plains"}"#), player.position, &w),
            ),
            (
                "entity type",
                entity(&j(r#"{"minecraft:entity_type": "player"}"#), &player, &w, o),
            ),
            (
                "sub-predicate key",
                entity(&j(r#"{"entity_type": "minecraft:player"}"#), &player, &w, o),
            ),
            (
                "effect key",
                entity(
                    &j(r#"{"minecraft:effects": {"speed": {}}}"#),
                    &player,
                    &w,
                    o,
                ),
            ),
            (
                "damage tag",
                damage_source(
                    &j(r##"{"tags": [{"id": "#is_projectile", "expected": true}]}"##),
                    &arrow,
                    &w,
                    o,
                ),
            ),
            (
                "condition type",
                conditions(
                    &j(r#"{"type": "entity_properties", "entity": "this",
                        "predicate": {"minecraft:entity_type": "minecraft:player"}}"#),
                    &ctx,
                    &w,
                ),
            ),
            // `TagPredicate.id` is a holder set: one damage type is that type.
            (
                "damage type",
                damage_source(&j(r#"{"tags": [{"id": "arrow"}]}"#), &arrow, &w, o),
            ),
            // Near misses stay misses.
            (
                "other item",
                !id_matches(&j(r#"["dirt", "stone"]"#), "item", &stone.id, &w),
            ),
            (
                "other dimension",
                !location(&j(r#"{"dimension": "the_nether"}"#), player.position, &w),
            ),
            (
                "other effect",
                !entity(&j(r#"{"effects": {"slowness": {}}}"#), &player, &w, o),
            ),
            (
                "other damage type",
                !damage_source(&j(r#"{"tags": [{"id": "fireball"}]}"#), &arrow, &w, o),
            ),
            (
                "the type key is no sub-predicate",
                !entity(&j(r#"{"type": "player"}"#), &player, &w, o),
            ),
        ];
        let failed: Vec<&str> = cases.iter().filter(|c| !c.1).map(|c| c.0).collect();
        assert!(
            failed.is_empty(),
            "bare ids not read as minecraft: {failed:?}"
        );
    }
    /// Sources that know the clocks of one layout, for binding `time_check`.
    struct Clocks(Arc<sunrise_world::loot::access::ClockLayout>);
    impl GenerationSources for Clocks {
        fn rows(&self) -> &dyn sunrise_world::rows::RegistryRows {
            &data::NoSources
        }
        fn has_entry(
            &self,
            registry: sunrise_world::loot::kinds::RegistryKind,
            id: &sunrise_core::identifier::Identifier,
        ) -> bool {
            registry == sunrise_world::loot::kinds::RegistryKind::WorldClock
                && self.0.resolve(id.as_str()).is_some()
        }
        fn has_tag(
            &self,
            _: sunrise_world::loot::kinds::RegistryKind,
            _: &sunrise_core::identifier::Identifier,
        ) -> bool {
            false
        }
        fn has_row_tag(
            &self,
            _: sunrise_world::rows::RowRegistry,
            _: &sunrise_core::identifier::Identifier,
        ) -> bool {
            false
        }
        fn has_param_set(&self, _: &sunrise_core::identifier::Identifier) -> bool {
            false
        }
        fn registered(&self) -> Option<&dyn sunrise_world::loot::bind::LootRegistry> {
            None
        }
    }
    /// A bound `player` predicate tested with a fixed seed and the Overworld clock at tick 30000.
    fn holds(player: &BoundCondition, ctx: &Entities, w: &dyn World) -> bool {
        use sunrise_world::loot::access::{LootCx, LootFacts, LootOps, ParamSet};
        use sunrise_world::proof::k_p1::{ProofEffects, ProofItems, ProofReads};
        let layout = sunrise_world::loot::access::ClockLayout::builtin();
        let overworld = layout.resolve("minecraft:overworld").unwrap();
        let totals: Arc<[i64]> = layout
            .ids()
            .map(|id| if id == overworld { 30000 } else { 0 })
            .collect();
        let reads =
            ProofReads::new(sunrise_world::loot::access::ClockValues::new(layout, totals).unwrap());
        let items = ProofItems {
            modifiers: Vec::new(),
        };
        let facts = LootFacts {
            set: ParamSet::default(),
            origin: None,
            this: None,
            interacting: None,
            target: None,
            attacker: None,
            direct_attacker: None,
            last_damage_player: None,
            damage: None,
            tool: None,
            tool_extra: None,
            explosion_radius: None,
            block: None,
            enchantment_level: None,
            enchantment_active: None,
            container: None,
            luck: 0.0,
        };
        let mut effects = ProofEffects::default();
        let mut random = sunrise_core::random::LegacyRandom::new(7);
        let mut cx = LootCx {
            ops: LootOps {
                facts: &facts,
                reads: &reads,
                items: &items,
                dynamic: None,
                effects: &mut effects,
            },
            stream: &mut random,
        };
        player.test(ctx, w, &mut cx).unwrap()
    }
    struct Weather<F>(F);
    impl<F: Fn() -> (bool, bool)> World for Weather<F> {
        fn is_loaded(&self, pos: [i32; 3]) -> bool {
            Flat.is_loaded(pos)
        }
        fn dimension(&self) -> &str {
            Flat.dimension()
        }
        fn weather(&self) -> (bool, bool) {
            (self.0)()
        }
        fn biome(&self, pos: [i32; 3]) -> String {
            Flat.biome(pos)
        }
        fn structures(&self, pos: [i32; 3]) -> Vec<String> {
            Flat.structures(pos)
        }
        fn block(&self, pos: [i32; 3]) -> (String, BTreeMap<String, String>) {
            Flat.block(pos)
        }
        fn fluid(&self, pos: [i32; 3]) -> Option<String> {
            Flat.fluid(pos)
        }
        fn can_see_sky(&self, pos: [i32; 3]) -> bool {
            Flat.can_see_sky(pos)
        }
        fn light(&self, pos: [i32; 3]) -> i32 {
            Flat.light(pos)
        }
        fn smokey(&self, pos: [i32; 3]) -> bool {
            Flat.smokey(pos)
        }
        fn in_tag(&self, registry: &str, tag: &str, id: &str) -> bool {
            Flat.in_tag(registry, tag, id)
        }
    }

    #[test]
    fn custom_criteria_decode_the_player_field_but_leave_custom_fields_opaque() {
        let raining = Weather(|| (true, false));
        let ctx = Entities {
            this: None,
            origin: [0.0; 3],
            tool: None,
            event_block: None,
            target: None,
            interacting: None,
        };
        let definition = |player| {
            serde_json::json!({"criteria": {"seen": {
                "trigger": "test:connected",
                "conditions": {"player": player, "custom": {"type": "test:shape", "terms": false}}
            }}})
        };
        // Missing required `terms` fails at load.
        let malformed = definition(serde_json::json!({"type": "minecraft:all_of"}));
        assert!(parse("test:malformed", &malformed).is_none());
        let valid = definition(serde_json::json!({"type": "minecraft:all_of", "terms": []}));
        let advancement = parse("test:valid", &valid).unwrap();
        assert_eq!(advancement.criteria[0].conditions["custom"]["terms"], false);
        assert!(holds(
            advancement.criteria[0].player.as_ref().unwrap(),
            &ctx,
            &Flat
        ));
        // `LootItemRandomChanceCondition` with a literal chance draws once and can match;
        // a kind this evaluator cannot answer is refused at load, not left to never match.
        let sure =
            definition(serde_json::json!({"type": "minecraft:random_chance", "chance": 1.0}));
        let sure = parse("test:sure", &sure).unwrap();
        assert!(holds(
            sure.criteria[0].player.as_ref().unwrap(),
            &ctx,
            &Flat
        ));
        let never =
            definition(serde_json::json!({"type": "minecraft:random_chance", "chance": 0.0}));
        let never = parse("test:never", &never).unwrap();
        assert!(!holds(
            never.criteria[0].player.as_ref().unwrap(),
            &ctx,
            &Flat
        ));
        // A provider chance is a vanilla condition too: it loads and the shared evaluator draws it.
        let provider = definition(serde_json::json!({
            "type": "minecraft:random_chance",
            "chance": {"type": "minecraft:constant", "value": 1.0}
        }));
        let provider = parse("test:provider", &provider).unwrap();
        assert!(holds(
            provider.criteria[0].player.as_ref().unwrap(),
            &ctx,
            &Flat
        ));
        // `time_check` and the value checks are vanilla conditions: a data pack using them loads,
        // and the shared evaluator answers with the clock at tick 30000 (6000 of a 24000 period).
        let sources = Clocks(sunrise_world::loot::access::ClockLayout::new([
            "test:ghost".into(),
        ]));
        let tested = |condition: serde_json::Value| {
            let loaded = parse_with(
                "test:vanilla",
                &definition(condition),
                &mut PredicateSource::with_sources(&sources),
            )
            .unwrap();
            holds(loaded.criteria[0].player.as_ref().unwrap(), &ctx, &Flat)
        };
        let time = |extra: serde_json::Value| {
            let mut check = serde_json::json!({
                "type": "minecraft:time_check", "clock": "minecraft:overworld"
            });
            check
                .as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            check
        };
        assert!(tested(time(
            serde_json::json!({"value": {"min": 29000, "max": 31000}})
        )));
        assert!(!tested(time(serde_json::json!({"value": {"min": 31000}}))));
        assert!(tested(time(
            serde_json::json!({"period": 24000, "value": 6000})
        )));
        assert!(!tested(time(
            serde_json::json!({"period": 24000, "value": {"max": 5999}})
        )));
        assert!(!tested(time(serde_json::json!({"period": 0, "value": {}}))));
        let other = serde_json::json!({
            "type": "minecraft:time_check", "clock": "test:ghost", "value": {}
        });
        assert!(
            !tested(other),
            "a clock the level does not have never matches"
        );
        assert!(tested(serde_json::json!({
            "type": "minecraft:int_value_check", "value": 5, "test": {"min": 5, "max": 5}
        })));
        assert!(!tested(serde_json::json!({
            "type": "minecraft:float_value_check", "value": 0.5, "test": {"min": 0.75}
        })));
        // A vanilla condition whose parameter an advancement lacks loads and does not match.
        assert!(!tested(
            serde_json::json!({"type": "minecraft:killed_by_player"})
        ));
        // Neither vanilla nor registered: refused at load.
        let unknown = definition(serde_json::json!({"type": "test:nobody_registered"}));
        assert!(parse("test:unknown", &unknown).is_none());
        // Conflicting `condition` discriminator must not override the decoded `type`,
        // both at top level and nested inside `all_of`.
        let conflicting = definition(serde_json::json!({
            "type": "minecraft:weather_check",
            "raining": true,
            "condition": "minecraft:all_of"
        }));
        let bound = parse("test:conflicting", &conflicting)
            .unwrap()
            .criteria
            .pop()
            .unwrap();
        assert_eq!(bound.conditions["custom"]["terms"], false);
        let player = bound.player.unwrap();
        assert!(!holds(&player, &ctx, &Flat));
        assert!(holds(&player, &ctx, &raining));

        let nested_conflicting = definition(serde_json::json!({
            "type": "minecraft:all_of",
            "condition": "minecraft:weather_check",
            "terms": [{
                "type": "minecraft:weather_check",
                "raining": true,
                "condition": "minecraft:all_of"
            }]
        }));
        let player = parse("test:nested", &nested_conflicting)
            .unwrap()
            .criteria
            .pop()
            .unwrap()
            .player
            .unwrap();
        assert!(!holds(&player, &ctx, &Flat));
        assert!(holds(&player, &ctx, &raining));

        // `AdvancementRewards.CODEC`: an invalid reward identifier refuses the file.
        let rewarding = |rewards| {
            parse(
                "test:rewards",
                &serde_json::json!({"criteria": {"seen": {"trigger": "test:custom"}}, "rewards": rewards}),
            )
        };
        assert!(rewarding(serde_json::json!({"loot": ["test:chests/gold", "#test:prizes"], "recipes": ["test:bread"], "function": "test:reward"})).is_some());
        for invalid in [
            serde_json::json!({"loot": ["no good"]}),
            serde_json::json!({"loot": ["#bad tag"]}),
            serde_json::json!({"recipes": ["test:ok", "no good"]}),
            serde_json::json!({"function": "test:bad function"}),
        ] {
            assert!(rewarding(invalid.clone()).is_none(), "{invalid}");
        }

        // Unresolved predicate references (top-level and nested) fail at load;
        // valid references in the active registry bind and evaluate.
        assert!(
            parse(
                "test:missing_ref",
                &definition(serde_json::json!("test:missing"))
            )
            .is_none()
        );
        assert!(
            parse(
                "test:missing_nested",
                &definition(serde_json::json!({
                    "type": "minecraft:all_of",
                    "terms": ["test:missing"]
                }))
            )
            .is_none()
        );
        let predicates = HashMap::from([(
            "test:rainy".to_owned(),
            serde_json::json!({
                "type": "minecraft:weather_check",
                "raining": true,
                "condition": "minecraft:all_of"
            }),
        )]);
        let mut source =
            PredicateSource::from_predicates(&predicates, default_generation(), &data::NoSources);
        let bound_ref = parse_with(
            "test:valid_ref",
            &definition(serde_json::json!({
                "type": "minecraft:all_of",
                "terms": ["test:rainy"]
            })),
            &mut source,
        )
        .unwrap()
        .criteria
        .pop()
        .unwrap()
        .player
        .unwrap();
        assert!(!holds(&bound_ref, &ctx, &Flat));
        assert!(holds(&bound_ref, &ctx, &raining));

        // Loading a data directory binds references against `data/<ns>/predicate/`.
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("test/advancement")).unwrap();
        std::fs::create_dir_all(dir.path().join("test/predicate")).unwrap();
        std::fs::write(
            dir.path().join("test/predicate/rainy.json"),
            serde_json::json!({"type": "minecraft:weather_check", "raining": true}).to_string(),
        )
        .unwrap();
        std::fs::write(
            dir.path().join("test/advancement/good.json"),
            definition(serde_json::json!({"type": "minecraft:all_of", "terms": ["test:rainy"]}))
                .to_string(),
        )
        .unwrap();
        std::fs::write(
            dir.path().join("test/advancement/bad.json"),
            definition(serde_json::json!({"type": "minecraft:all_of", "terms": ["test:unknown"]}))
                .to_string(),
        )
        .unwrap();
        let tree = Tree::load(dir.path(), default_generation(), &data::NoSources);
        assert!(tree.get("test:bad").is_none());
        let good = tree.get("test:good").unwrap().criteria[0]
            .player
            .as_ref()
            .unwrap();
        assert!(!holds(good, &ctx, &Flat));
        assert!(holds(good, &ctx, &raining));
    }

    #[test]
    fn saved_advancements_keep_java_hash_map_criteria_order() {
        let dir = tempfile::tempdir().unwrap();
        let tree = Tree::load(dir.path(), default_generation(), &data::NoSources);
        let mut progress = Progress::default();
        progress.grant("test:a", "b", "d");
        progress.grant("test:a", "q", "d");
        let saved = progress.to_ordered_json(&tree, 7);
        // Java hashes "q" (113) to bucket 1 and "b" (98) to bucket 2, so `HashMap` yields q first.
        assert_eq!(
            serde_json::to_string(&saved).unwrap(),
            r#"{"test:a":{"criteria":{"q":"d","b":"d"},"done":false},"DataVersion":7}"#
        );
    }

    #[test]
    fn custom_player_predicates_share_deep_overlay_holders_and_short_circuit_in_order() {
        use serde_json::json;
        use std::cell::Cell;
        use sunrise_world::loot::PackOverlay;

        let root = tempfile::tempdir().unwrap();
        let mut files = Vec::new();
        let mut put =
            |key: String, data: Value| files.push((key, vec![data.to_string().into_bytes()]));
        // Each holder is a separate, shallow JSON document. The resulting graph is deep.
        const DEPTH: usize = 4_096;
        for i in 0..DEPTH {
            put(
                format!("predicate/test:node{i}"),
                json!({"type": "inverted", "term": format!("test:node{}", i + 1)}),
            );
        }
        put(
            format!("predicate/test:node{DEPTH}"),
            json!({"type": "all_of", "terms": [
                {"type": "any_of", "terms": [
                    {"type": "weather_check", "raining": true}, "test:skipped"
                ]},
                {"type": "weather_check", "thundering": true},
                {"type": "inverted", "term": {"type": "all_of", "terms": [
                    {"type": "weather_check", "raining": true}, "test:skipped"
                ]}}
            ]}),
        );
        put(
            "predicate/test:skipped".into(),
            json!({"type": "weather_check"}),
        );
        put("predicate/test:cycle_a".into(), json!("test:cycle_b"));
        put("predicate/test:cycle_b".into(), json!("test:cycle_a"));
        for (id, player) in [
            ("one", json!("test:node0")),
            (
                "shared",
                json!({"type": "all_of", "terms": ["test:node0", "test:node0"]}),
            ),
            (
                "cyclic",
                json!({"type": "any_of", "terms": ["test:skipped", "test:cycle_a"]}),
            ),
        ] {
            put(
                format!("advancement/test:{id}"),
                json!({"criteria": {"seen": {
                    "trigger": "test:connected", "conditions": {"player": player}
                }}}),
            );
        }

        let tree = Tree::load_with(
            root.path(),
            &PackOverlay::new(&files),
            default_generation(),
            &data::NoSources,
        );
        assert!(tree.get("test:cyclic").is_none());
        let player = tree.get("test:one").unwrap().criteria[0]
            .player
            .as_ref()
            .unwrap();
        let shared = tree.get("test:shared").unwrap().criteria[0]
            .player
            .as_ref()
            .unwrap();
        // A reference in another criterion and duplicate incoming edges share the registry node.
        assert!(Arc::ptr_eq(&player.0, &shared.0.terms[0].0));
        assert!(Arc::ptr_eq(&player.0, &shared.0.terms[1].0));

        let ctx = Entities {
            this: None,
            origin: [0.0; 3],
            tool: None,
            event_block: None,
            target: None,
            interacting: None,
        };
        let calls = Cell::new(0);
        let weather = Weather(|| {
            let i = calls.get();
            calls.set(i + 1);
            [(true, false), (false, true), (false, false)][i]
        });
        assert!(holds(player, &ctx, &weather));
        assert_eq!(calls.get(), 3);
        drop(tree);
    }

    /// A `#tag` in a reward's loot, a recipe trigger or the loot table trigger that is not bound
    /// refuses the advancement (`HolderSetCodec.lookupTag`); a bound one and a plain id pass.
    #[test]
    fn an_unbound_tag_in_loot_or_recipes_is_reported() {
        let a = parse(
            "test:a",
            &serde_json::json!({"criteria": {
                "unlocked": {"trigger": "recipe_unlocked", "conditions": {"recipes": "#gone"}},
                "crafted": {"trigger": "recipe_crafted", "conditions": {"recipes": "#kept"}},
                "opened": {"trigger": "player_generates_container_loot",
                    "conditions": {"loot_tables": "#lost"}},
                "plain": {"trigger": "recipe_unlocked", "conditions": {"recipes": "stick"}}
            }, "rewards": {"loot": ["#minecraft:missing", "#kept", "test:table"]}}),
        )
        .unwrap();
        let mut tree = Tree::default();
        tree.list.push(a);
        let mut refused = tree.unbound_tags(|registry, tag| {
            registry == "recipe" && tag == "minecraft:kept"
                || registry == "loot_table" && tag == "minecraft:kept"
        });
        refused.sort();
        assert_eq!(
            refused,
            [
                "advancement test:a: Missing tag: 'minecraft:gone' in 'recipe'",
                "advancement test:a: Missing tag: 'minecraft:lost' in 'loot_table'",
                "advancement test:a: Missing tag: 'minecraft:missing' in 'loot_table'",
            ]
        );
    }

    /// A bare trigger, item or recipe id reaches the indexes as `minecraft:`.
    #[test]
    fn bare_ids_reach_the_trigger_and_item_indexes() {
        let a = parse(
            "test:a",
            &serde_json::json!({"criteria": {
                "items": {"trigger": "inventory_changed",
                    "conditions": {"items": [{"items": ["cobblestone", "#planks"]}]}},
                "recipe": {"trigger": "recipe_unlocked", "conditions": {"recipes": "stick"}}
            }}),
        )
        .unwrap();
        let mut tree = Tree::default();
        for (ci, c) in a.criteria.iter().enumerate() {
            tree.by_trigger
                .entry(c.trigger.clone())
                .or_default()
                .push((0, ci));
        }
        tree.list.push(a);
        tree.index_recipes();
        let index = InventoryIndex::build(&tree, |tag| match tag {
            "minecraft:planks" => vec!["minecraft:oak_planks"],
            _ => Vec::new(),
        });
        let mut failed = Vec::new();
        if !tree.by_trigger.contains_key("minecraft:inventory_changed") {
            failed.push("trigger");
        }
        if index.candidates(["minecraft:cobblestone"]).is_empty() {
            failed.push("item index id");
        }
        if index.candidates(["minecraft:oak_planks"]).is_empty() {
            failed.push("item index tag");
        }
        if tree.recipe_criteria("minecraft:stick").is_empty() {
            failed.push("recipe index");
        }
        assert!(
            failed.is_empty(),
            "bare ids not read as minecraft: {failed:?}"
        );
    }
    #[test]
    fn predicates_match_tags_ranges_and_locations() {
        let w = Flat;
        let stone = ItemView {
            id: "minecraft:cobblestone".into(),
            count: 3,
            ..Default::default()
        };
        assert!(item(
            &serde_json::json!({"items": "#minecraft:stone_tool_materials"}),
            &stone,
            &w
        ));
        assert!(!item(
            &serde_json::json!({"items": "minecraft:dirt"}),
            &stone,
            &w
        ));
        assert!(item(&serde_json::json!({"count": {"min": 2}}), &stone, &w));
        let player = EntityView {
            kind: "minecraft:player".into(),
            position: [0.5, 64.0, 0.5],
            ..Default::default()
        };
        let cond = serde_json::json!({
            "type": "minecraft:entity_properties",
            "entity": "this",
            "predicate": {"minecraft:location": {"structures": "minecraft:village_plains"}}
        });
        let ctx = Entities {
            this: Some(&player),
            origin: player.position,
            tool: None,
            event_block: None,
            target: None,
            interacting: None,
        };
        assert!(conditions(&cond, &ctx, &w));
        let mut p = Progress::default();
        let a = parse(
            "minecraft:t",
            &serde_json::json!({"criteria": {"a": {"trigger": "minecraft:tick"}, "b": {"trigger": "minecraft:tick"}},
                "requirements": [["a", "b"]]}),
        )
        .unwrap();
        assert!(!p.done(&a));
        p.grant("minecraft:t", "b", "now");
        assert!(p.done(&a));
    }
    /// `DisplayInfo.icon` is an `ItemStackTemplate`: the loaded icon keeps its components.
    #[test]
    fn a_display_icon_keeps_its_components() {
        let a = parse(
            "minecraft:t",
            &serde_json::json!({
                "display": {
                    "background": "minecraft:gui/advancements/backgrounds/stone",
                    "icon": {
                        "id": "minecraft:wooden_pickaxe",
                        "components": {"minecraft:enchantment_glint_override": true}
                    },
                    "title": "t",
                    "description": "d"
                },
                "criteria": {"a": {"trigger": "minecraft:tick"}}
            }),
        )
        .unwrap();
        let icon = a.display.unwrap().icon;
        assert_eq!(&*icon.item, "minecraft:wooden_pickaxe");
        assert!(icon.has_foil(None), "the glint override survives the load");
    }
    /// `Advancement.CODEC`: no criteria, and requirements that name a criterion the
    /// advancement lacks or leave one of its own out, refuse the file.
    #[test]
    fn criteria_and_requirements_must_match_as_the_codec_demands() {
        let tick = serde_json::json!({"trigger": "minecraft:tick"});
        assert!(parse("minecraft:free", &serde_json::json!({"criteria": {}})).is_none());
        let unknown = serde_json::json!({"criteria": {"a": tick}, "requirements": [["b"]]});
        assert!(parse("minecraft:t", &unknown).is_none());
        let missing = serde_json::json!({"criteria": {"a": tick, "b": tick},
            "requirements": [["a"]]});
        assert!(parse("minecraft:t", &missing).is_none());
        let exact = serde_json::json!({"criteria": {"a": tick}, "requirements": [["a"]]});
        assert!(parse("minecraft:t", &exact).is_some());
    }
    /// `Advancement.validate`: a visible root needs a background, and only a root may have one.
    #[test]
    fn backgrounds_belong_to_visible_roots_only() {
        let display = |background: Option<&str>| {
            serde_json::json!({"icon": {"id": "minecraft:stone"}, "title": "t",
                "description": "d", "background": background})
        };
        let criteria = serde_json::json!({"a": {"trigger": "minecraft:tick"}});
        let stone = "minecraft:gui/advancements/backgrounds/stone";
        let load = |parent: Option<&str>, display: serde_json::Value| {
            parse(
                "minecraft:t",
                &serde_json::json!({"parent": parent, "display": display, "criteria": criteria}),
            )
        };
        assert!(load(None, display(None)).is_none());
        assert!(load(None, display(Some(stone))).is_some());
        assert!(load(Some("minecraft:r"), display(Some(stone))).is_none());
        assert!(load(Some("minecraft:r"), display(None)).is_some());
        let hidden_root = serde_json::json!({"criteria": criteria});
        assert!(parse("minecraft:t", &hidden_root).is_some());
    }
    #[test]
    fn layout_spreads_children_like_tree_node_position() {
        let mut tree = Tree::default();
        let shown = Display {
            icon: crate::items::ItemStack::new("minecraft:air", 1),
            title: Value::Null,
            description: Value::Null,
            frame: Frame::Task,
            background: None,
            show_toast: true,
            announce: true,
            hidden: false,
        };
        // Sorted ids; "b" names a parent that sorts after it.
        for (id, parent) in [
            ("a", Some("r")),
            ("b", Some("e")),
            ("c", Some("a")),
            ("d", Some("a")),
            ("e", Some("r")),
            ("r", None),
        ] {
            tree.by_id.insert(id.into(), tree.list.len());
            tree.list.push(Advancement {
                id: id.into(),
                parent: parent.map(Into::into),
                display: Some(shown.clone()),
                criteria: Vec::new(),
                requirements: Vec::new(),
                rewards: Rewards::default(),
            });
        }
        let kids = tree.children();
        assert_eq!(kids[5], vec![0, 4]);
        let l = tree.layout();
        assert_eq!(l[5], Some((0, 1.25)));
        assert_eq!(l[0], Some((1, 0.5)));
        assert_eq!(l[2], Some((2, 0.0)));
        assert_eq!(l[3], Some((2, 1.0)));
        assert_eq!(l[4], Some((1, 2.0)));
        assert_eq!(l[1], Some((2, 2.0)));
    }
    /// A tree of the given advancements, indexed as `load_with` does.
    fn tree_of(list: &[(&str, Value)]) -> Tree {
        let mut tree = Tree::default();
        for (id, v) in list {
            let a = parse(id, v).expect("an advancement");
            for (ci, c) in a.criteria.iter().enumerate() {
                (tree.by_trigger.entry(c.trigger.clone()).or_default()).push((tree.list.len(), ci));
            }
            tree.by_id.insert((*id).into(), tree.list.len());
            tree.list.push(a);
        }
        tree.index_player_facts();
        tree
    }
    /// Whether the player `facts` match `{"type_specific/player": p}`.
    fn player_matches(p: Value, facts: &PlayerFacts) -> bool {
        let me = EntityView {
            kind: "minecraft:player".into(),
            player_facts: facts.clone(),
            ..EntityView::default()
        };
        entity(&json!({"type_specific/player": p}), &me, &Flat, [0.0; 3])
    }
    #[test]
    fn player_level_is_tested_in_its_bounds() {
        let five = PlayerFacts {
            level: Some(5),
            ..PlayerFacts::default()
        };
        for (level, expected) in [
            (json!({"min": 5}), true),
            (json!({"min": 6}), false),
            (json!({"max": 4}), false),
            (json!({"min": 1, "max": 5}), true),
            (json!(5), true),
            (json!(6), false),
        ] {
            assert_eq!(
                player_matches(json!({"level": level}), &five),
                expected,
                "{level}"
            );
        }
        // Not filled: a level asked fails, none asked passes.
        assert!(!player_matches(
            json!({"level": {"min": 0}}),
            &PlayerFacts::default()
        ));
        assert!(player_matches(json!({}), &PlayerFacts::default()));
    }
    #[test]
    fn player_food_tests_level_and_saturation_in_their_bounds() {
        let fed = PlayerFacts {
            food: Some((17, 3.0)),
            ..PlayerFacts::default()
        };
        for (food, expected) in [
            (json!({}), true),
            (json!({"level": {"min": 17}}), true),
            (json!({"level": {"min": 18}}), false),
            (json!({"level": {"max": 16}}), false),
            (json!({"level": 17}), true),
            (json!({"saturation": {"min": 3.0}}), true),
            (json!({"saturation": {"min": 3.5}}), false),
            (json!({"saturation": {"max": 2.9}}), false),
            (
                json!({"level": {"min": 17}, "saturation": {"max": 3.0}}),
                true,
            ),
            (
                json!({"level": {"min": 17}, "saturation": {"min": 3.5}}),
                false,
            ),
            (
                json!({"level": {"min": 18}, "saturation": {"min": 3.0}}),
                false,
            ),
        ] {
            assert_eq!(
                player_matches(json!({"food": food}), &fed),
                expected,
                "{food}"
            );
        }
        // The saturation float widens to a double: 1.2f is 1.2000000476837158.
        let widened = PlayerFacts {
            food: Some((20, 1.2)),
            ..PlayerFacts::default()
        };
        assert!(player_matches(
            json!({"food": {"saturation": {"min": 1.2}}}),
            &widened
        ));
        assert!(!player_matches(
            json!({"food": {"saturation": {"max": 1.2}}}),
            &widened
        ));
        // No food known: food asked fails, even unbounded.
        assert!(!player_matches(
            json!({"food": {}}),
            &PlayerFacts::default()
        ));
    }
    #[test]
    fn player_stats_match_each_counter_by_type_and_id() {
        let mut counts: BTreeMap<String, BTreeMap<String, i32>> = BTreeMap::new();
        (counts.entry("minecraft:custom".into()).or_default())
            .insert("minecraft:walk_one_cm".into(), 1000);
        (counts.entry("minecraft:mined".into()).or_default()).insert("minecraft:stone".into(), 3);
        let facts = PlayerFacts {
            stats: Some(counts),
            ..PlayerFacts::default()
        };
        let stat =
            |ty: &str, id: &str, value: Value| json!({"type": ty, "stat": id, "value": value});
        for (stats, expected) in [
            (
                vec![stat(
                    "minecraft:custom",
                    "minecraft:walk_one_cm",
                    json!({"min": 1000}),
                )],
                true,
            ),
            (
                vec![stat(
                    "minecraft:custom",
                    "minecraft:walk_one_cm",
                    json!({"min": 1001}),
                )],
                false,
            ),
            (
                vec![stat(
                    "minecraft:custom",
                    "minecraft:walk_one_cm",
                    json!({"max": 999}),
                )],
                false,
            ),
            // Bare ids are `minecraft:` ones.
            (
                vec![stat("custom", "walk_one_cm", json!({"min": 1000}))],
                true,
            ),
            // The same id under another type is another counter: never counted, 0.
            (
                vec![stat(
                    "minecraft:mined",
                    "minecraft:walk_one_cm",
                    json!({"min": 1}),
                )],
                false,
            ),
            (
                vec![stat(
                    "minecraft:mined",
                    "minecraft:walk_one_cm",
                    json!({"max": 0}),
                )],
                true,
            ),
            (
                vec![stat("minecraft:killed", "minecraft:zombie", json!(0))],
                true,
            ),
            // Every entry must match.
            (
                vec![
                    stat("minecraft:mined", "minecraft:stone", json!({"min": 3})),
                    stat(
                        "minecraft:custom",
                        "minecraft:walk_one_cm",
                        json!({"min": 5000}),
                    ),
                ],
                false,
            ),
            (
                vec![
                    stat("minecraft:mined", "minecraft:stone", json!({"min": 3})),
                    stat(
                        "minecraft:custom",
                        "minecraft:walk_one_cm",
                        json!({"min": 500}),
                    ),
                ],
                true,
            ),
        ] {
            let p = json!({"stats": stats});
            assert_eq!(player_matches(p.clone(), &facts), expected, "{p}");
        }
        let walked = json!({"stats": [stat("custom", "walk_one_cm", json!({"min": 0}))]});
        assert!(!player_matches(walked, &PlayerFacts::default()));
    }
    #[test]
    fn player_recipes_are_known_or_not_as_asked() {
        let facts = PlayerFacts {
            recipes: Some(["minecraft:iron_pickaxe".to_owned()].into()),
            ..PlayerFacts::default()
        };
        for (recipes, expected) in [
            (json!({"minecraft:iron_pickaxe": true}), true),
            (json!({"iron_pickaxe": true}), true),
            (json!({"minecraft:iron_pickaxe": false}), false),
            (json!({"minecraft:diamond_pickaxe": false}), true),
            (json!({"minecraft:diamond_pickaxe": true}), false),
            (
                json!({"minecraft:iron_pickaxe": true, "minecraft:diamond_pickaxe": true}),
                false,
            ),
        ] {
            assert_eq!(
                player_matches(json!({"recipes": recipes}), &facts),
                expected,
                "{recipes}"
            );
        }
        let unknown = json!({"recipes": {"minecraft:diamond_pickaxe": false}});
        assert!(!player_matches(unknown, &PlayerFacts::default()));
    }
    #[test]
    fn player_advancements_are_done_or_have_their_criteria_as_asked() {
        let tick = json!({"trigger": "minecraft:tick"});
        let tree = Arc::new(tree_of(&[(
            "pack:a",
            json!({"criteria": {"x": tick, "y": tick}}),
        )]));
        let mut progress = Progress::default();
        progress.grant("pack:a", "x", "2026-11-04 12:00:00 +0000");
        let half = PlayerFacts {
            advancements: Some((tree.clone(), progress.clone())),
            ..PlayerFacts::default()
        };
        for (advancements, expected) in [
            (json!({"pack:a": true}), false),
            (json!({"pack:a": false}), true),
            (json!({"pack:a": {"x": true}}), true),
            (json!({"pack:a": {"x": false}}), false),
            (json!({"pack:a": {"y": true}}), false),
            (json!({"pack:a": {"y": false}}), true),
            (json!({"pack:a": {"x": true, "y": true}}), false),
            // A criterion the advancement doesn't have, or an advancement
            // that isn't loaded, matches nothing.
            (json!({"pack:a": {"z": false}}), false),
            (json!({"pack:missing": false}), false),
        ] {
            assert_eq!(
                player_matches(json!({"advancements": advancements}), &half),
                expected,
                "{advancements}"
            );
        }
        progress.grant("pack:a", "y", "2026-11-04 12:00:01 +0000");
        let done = PlayerFacts {
            advancements: Some((tree, progress)),
            ..PlayerFacts::default()
        };
        assert!(player_matches(
            json!({"advancements": {"pack:a": true}}),
            &done
        ));
        assert!(!player_matches(
            json!({"advancements": {"pack:a": false}}),
            &done
        ));
        let asked = json!({"advancements": {"pack:a": false}});
        assert!(!player_matches(asked, &PlayerFacts::default()));
    }
    #[test]
    fn player_facts_are_asked_by_the_triggers_that_name_them() {
        let player = |p: Value| {
            json!({"player": [{"condition": "minecraft:entity_properties", "entity": "this",
                "predicate": {"minecraft:type_specific/player": p}}]})
        };
        let tree = tree_of(&[
            (
                "pack:walk",
                json!({"criteria": {"c": {"trigger": "minecraft:tick",
                    "conditions": player(json!({"stats": [{"type": "minecraft:custom",
                        "stat": "minecraft:walk_one_cm", "value": {"min": 1}}]}))}}}),
            ),
            (
                "pack:milestone",
                json!({"criteria": {"c": {"trigger": "minecraft:location",
                    "conditions": player(json!({"advancements": {"pack:walk": true},
                        "level": {"min": 30}}))}}}),
            ),
            (
                "pack:ref",
                json!({"criteria": {"c": {"trigger": "minecraft:inventory_changed",
                    "conditions": {"player": [{"condition": "minecraft:reference",
                        "name": "pack:p"}]}}}}),
            ),
            (
                "pack:recipe",
                json!({"criteria": {"c": {"trigger": "minecraft:recipe_unlocked",
                    "conditions": {"recipe": "minecraft:iron_pickaxe"}},
                    "d": {"trigger": "minecraft:using_item",
                    "conditions": player(json!({"gamemode": ["survival"]}))}}}),
            ),
        ]);
        let none = FactsAsked::default();
        assert_eq!(
            tree.player_facts_asked("minecraft:tick"),
            FactsAsked {
                stats: true,
                ..none
            }
        );
        assert_eq!(
            tree.player_facts_asked("minecraft:location"),
            FactsAsked {
                advancements: true,
                level: true,
                ..none
            }
        );
        assert_eq!(
            tree.player_facts_asked("minecraft:inventory_changed"),
            FactsAsked::ALL
        );
        assert_eq!(tree.player_facts_asked("minecraft:recipe_unlocked"), none);
        assert_eq!(tree.player_facts_asked("minecraft:using_item"), none);
    }
    #[test]
    fn a_command_predicate_asks_only_the_player_facts_it_names() {
        let player = |p: Value| {
            json!({"condition": "minecraft:entity_properties", "entity": "this",
                "predicate": {"type_specific/player": p}})
        };
        let none = FactsAsked::default();
        for (v, expected) in [
            // Nothing of the player's records: nothing copied.
            (
                json!({"condition": "minecraft:entity_properties", "entity": "this",
                "predicate": {"flags": {"is_sneaking": true}}}),
                none,
            ),
            (player(json!({"gamemode": ["survival"]})), none),
            (
                json!({"condition": "minecraft:random_chance", "chance": 0.5}),
                none,
            ),
            // A field named elsewhere than in a player predicate.
            (
                json!({"function": "minecraft:enchant_with_levels", "levels": 30,
                "conditions": [{"condition": "minecraft:inverted",
                "term": {"condition": "minecraft:entity_properties", "entity": "this",
                "predicate": {"minecraft:effects": {"minecraft:speed": {}}}}}]}),
                none,
            ),
            (
                player(json!({"level": {"min": 3}})),
                FactsAsked {
                    level: true,
                    ..none
                },
            ),
            // Nested in a list, under `inverted`, in an item modifier.
            (
                json!([{"function": "minecraft:set_count", "count": 2, "conditions": [
                    {"condition": "minecraft:inverted", "term": player(json!({
                        "stats": [], "recipes": {"minecraft:bread": true}}))}]}]),
                FactsAsked {
                    stats: true,
                    recipes: true,
                    ..none
                },
            ),
            (
                json!({"condition": "minecraft:all_of", "terms": [player(json!(
                    {"advancements": {"minecraft:story/root": true}}))]}),
                FactsAsked {
                    advancements: true,
                    ..none
                },
            ),
            // A predicate file could ask anything.
            (
                json!({"condition": "reference", "name": "pack:p"}),
                FactsAsked::ALL,
            ),
            (
                json!([{"function": "minecraft:reference", "name": "pack:m"}]),
                FactsAsked::ALL,
            ),
        ] {
            assert_eq!(facts_asked_in(&v), expected, "{v}");
        }
    }
    #[test]
    fn saved_dates_read_back_to_their_instant() {
        for secs in [0, 951_782_400, 1_792_216_800, 4_107_542_399] {
            assert_eq!(date_millis(&date_text(secs)), Some(secs * 1000));
        }
        assert_eq!(
            date_millis("2026-10-17 07:30:00 +0200"),
            date_millis("2026-10-17 05:30:00 +0000")
        );
        assert_eq!(date_millis("not a date"), None);
    }
    #[test]
    fn simulate_progression_advancements() {
        let mut tree = Tree::default();
        let advs = [
            ("minecraft:story/root", None),
            ("minecraft:story/mine_stone", Some("story/root")),
            (
                "minecraft:story/upgrade_tools",
                Some("minecraft:story/mine_stone"),
            ),
            ("minecraft:story/smelt_iron", Some("story/upgrade_tools")),
            (
                "minecraft:story/obtain_armor",
                Some("minecraft:story/smelt_iron"),
            ),
            (
                "minecraft:story/lava_bucket",
                Some("minecraft:story/smelt_iron"),
            ),
            (
                "minecraft:story/iron_tools",
                Some("minecraft:story/smelt_iron"),
            ),
            (
                "minecraft:story/deflect_arrow",
                Some("minecraft:story/obtain_armor"),
            ),
            (
                "minecraft:story/form_obsidian",
                Some("minecraft:story/lava_bucket"),
            ),
            (
                "minecraft:story/mine_diamond",
                Some("minecraft:story/iron_tools"),
            ),
            (
                "minecraft:story/enter_the_nether",
                Some("minecraft:story/form_obsidian"),
            ),
            (
                "minecraft:story/shiny_gear",
                Some("minecraft:story/mine_diamond"),
            ),
            (
                "minecraft:story/enchant_item",
                Some("minecraft:story/mine_diamond"),
            ),
            (
                "minecraft:story/cure_zombie_villager",
                Some("minecraft:story/enter_the_nether"),
            ),
            (
                "minecraft:story/follow_ender_eye",
                Some("minecraft:story/enter_the_nether"),
            ),
            (
                "minecraft:story/enter_the_end",
                Some("minecraft:story/follow_ender_eye"),
            ),
        ];
        for (id, parent) in advs {
            let a = parse(
                id,
                &serde_json::json!({
                    "parent": parent,
                    "criteria": {"crit": {"trigger": "minecraft:tick"}},
                    "display": {"icon": {"id": "minecraft:stone"}, "title": "t", "description": "d",
                        "background": parent.is_none().then_some("minecraft:gui/advancements/backgrounds/stone")}
                }),
            )
            .unwrap();
            tree.by_id.insert(id.to_string(), tree.list.len());
            tree.list.push(a);
        }
        for i in 16..124 {
            let id = format!("minecraft:custom/{i}");
            let a = parse(
                &id,
                &serde_json::json!({
                    "criteria": {"crit": {"trigger": "minecraft:tick"}},
                    "display": {"icon": {"id": "minecraft:stone"}, "title": "t", "description": "d",
                        "background": "minecraft:gui/advancements/backgrounds/stone"}
                }),
            )
            .unwrap();
            tree.by_id.insert(id, tree.list.len());
            tree.list.push(a);
        }
        fn get_list(tree: &Tree, target: Option<&str>, mode: &str) -> Vec<usize> {
            match target {
                None => (0..tree.list.len()).collect(),
                Some(id) => {
                    let i = *tree.by_id.get(id).unwrap();
                    let mut out = Vec::new();
                    if mode == "until" || mode == "through" {
                        let mut p = tree.list[i].parent.as_ref();
                        while let Some(&pi) = p.and_then(|pid| tree.by_id.get(pid)) {
                            out.push(pi);
                            p = tree.list[pi].parent.as_ref();
                        }
                    }
                    out.push(i);
                    if mode == "from" || mode == "through" {
                        let kids = tree.children();
                        fn add(kids: &[Vec<usize>], i: usize, out: &mut Vec<usize>) {
                            for &c in &kids[i] {
                                out.push(c);
                                add(kids, c, out);
                            }
                        }
                        add(&kids, i, &mut out);
                    }
                    out
                }
            }
        }
        fn grant(tree: &Tree, prog: &mut Progress, list: &[usize]) -> i32 {
            let mut count = 0;
            for &i in list {
                let a = &tree.list[i];
                if prog.done(a) {
                    continue;
                }
                for c in &a.criteria {
                    prog.grant(&a.id, &c.name, "now");
                }
                count += 1;
            }
            count
        }
        fn revoke(tree: &Tree, prog: &mut Progress, list: &[usize]) -> i32 {
            let mut count = 0;
            for &i in list {
                let a = &tree.list[i];
                let mut any = false;
                for c in &a.criteria {
                    any |= prog.revoke(&a.id, &c.name);
                }
                if any {
                    count += 1;
                }
            }
            count
        }

        let mut p = Progress::default();
        let until = get_list(&tree, Some("minecraft:story/smelt_iron"), "until");
        assert_eq!(grant(&tree, &mut p, &until), 4);

        let from = get_list(&tree, Some("minecraft:story/root"), "from");
        assert_eq!(grant(&tree, &mut p, &from), 12);

        let through = get_list(&tree, Some("minecraft:story/iron_tools"), "through");
        assert_eq!(revoke(&tree, &mut p, &through), 8);

        let all = get_list(&tree, None, "everything");
        let granted_everything = grant(&tree, &mut p, &all);
        assert_eq!(granted_everything, 116);
    }
    #[test]
    fn random_chance_literal_matches_official_seeded_float_and_continuation() {
        use sunrise_core::random::{LegacyRandom, RandomSource};
        let ctx = Entities {
            this: None,
            origin: [0.0; 3],
            tool: None,
            event_block: None,
            target: None,
            interacting: None,
        };
        for line in include_str!("../../../docs/parity/random-chance-seeded.jsonl").lines() {
            let row: Value = serde_json::from_str(line).unwrap();
            let mut random = LegacyRandom::new(row["seed"].as_i64().unwrap());
            let result = conditions_with(&row["input"], &ctx, &mut |v, ctx| {
                literal_random_chance(v, &mut || random.next_float())
                    .unwrap_or_else(|| conditions(v, ctx, &Flat))
            });
            assert_eq!(result, row["result"].as_bool().unwrap(), "{row}");
            let next: Vec<i64> = (0..4).map(|_| random.next_long()).collect();
            let expected: Vec<i64> = row["continuation"]
                .as_array()
                .unwrap()
                .iter()
                .map(|x| x.as_i64().unwrap())
                .collect();
            assert_eq!(next, expected, "{row}");
        }
    }
    #[test]
    fn existing_no_random_context_and_traversal_keep_their_behavior() {
        let ctx = Entities {
            this: None,
            origin: [0.0; 3],
            tool: None,
            event_block: None,
            target: None,
            interacting: None,
        };
        let z = json!({"type":"minecraft:random_chance","chance":0});
        let o = json!({"type":"minecraft:random_chance","chance":1});
        for (v, expected) in [
            (Value::Null, true),
            (json!([]), true),
            (z.clone(), false),
            (o.clone(), false),
            (json!({"type":"inverted","term":o}), true),
            (
                json!({"type":"all_of","terms":[z.clone(),Value::Null]}),
                false,
            ),
            (
                json!({"type":"any_of","terms":[z.clone(),Value::Null]}),
                true,
            ),
            (json!("h122:unsupported_reference"), false),
        ] {
            assert_eq!(conditions(&v, &ctx, &Flat), expected, "{v}");
        }
        let mut seen = vec![];
        let v =
            json!({"type":"any_of","terms":[{"type":"all_of","terms":[false,true]},true,false]});
        assert!(conditions_with(&v, &ctx, &mut |v, _| {
            seen.push(v.as_bool().unwrap());
            v.as_bool().unwrap()
        }));
        assert_eq!(seen, vec![false, true]);
    }
    #[test]
    fn unsupported_chance_shapes_keep_prior_false_without_a_draw() {
        let ctx = Entities {
            this: None,
            origin: [0.0; 3],
            tool: None,
            event_block: None,
            target: None,
            interacting: None,
        };
        let mut draws = 0;
        for v in [
            json!({"type":"random_chance","chance":{"type":"minecraft:uniform","min":0,"max":1}}),
            json!({"type":"random_chance"}),
            json!({"type":"random_chance","chance":"1"}),
            json!({"type":"random_chance","chance":1,"unsupported":true}),
        ] {
            assert_eq!(
                literal_random_chance(&v, &mut || {
                    draws += 1;
                    0.0
                }),
                None
            );
            assert!(!conditions(&v, &ctx, &Flat));
        }
        assert_eq!(draws, 0);
    }

    #[cfg(test)]
    mod movement_model_tests {
        use super::*;
        use serde_json::json;

        #[test]
        fn added_model_movement_units_exact_bounds_and_squared_bounds() {
            // Source-derived model proof; no moving Java/runtime claim.
            let m = MovementView {
                per_tick: [3.0 / 20.0, -4.0 / 20.0, 0.0],
                fall_distance: 7.25,
            };
            assert_eq!(m.per_tick.map(|n| n * 20.0), [3.0, -4.0, 0.0]);
            for p in [
                json!({"x":3.0,"y":-4.0,"z":0.0}),
                json!({"x":{"min":3.0,"max":3.0}}),
                json!({"speed":5.0,"horizontal_speed":3.0,"vertical_speed":4.0,"fall_distance":7.25}),
                json!({"speed":{"min":5.0,"max":5.0}}),
                // Doubles boundsSqr maps each bound through Mth.square, including its sign.
                json!({"speed":-5.0,"horizontal_speed":{"max":-3.0}}),
                json!({}),
            ] {
                assert!(movement(&p, m), "{p}");
            }
            for p in [
                json!({"x":3.0000000001}),
                json!({"x":{"min":3.0000000001}}),
                json!({"y":{"max":-4.0000000001}}),
                json!({"speed":{"max":4.9999999999}}),
                json!({"horizontal_speed":{"min":-4.0}}),
                json!({"vertical_speed":-4.0}),
                json!({"fall_distance":{"max":7.2499999999}}),
            ] {
                assert!(!movement(&p, m), "{p}");
            }
            assert!(!movement_range(&json!(3.0000000001), 3.0, false));
            assert!(
                range_f(&json!(3.0000000001), 3.0),
                "existing global tolerance is untouched"
            );
        }

        #[test]
        fn added_model_unprojected_is_distinct_from_actual_stationary() {
            let p = json!({"minecraft:movement":{}});
            let view = EntityView {
                kind: "minecraft:pig".into(),
                ..Default::default()
            };
            // Unprojected is explicitly unsupported, not claimed Java-correct.
            assert!(!entity(&p, &view, &super::Flat, [0.0; 3]));
            let view = EntityView {
                movement: Some(MovementView {
                    per_tick: [0.0; 3],
                    fall_distance: 0.0,
                }),
                ..view
            };
            assert!(entity(&p, &view, &super::Flat, [0.0; 3]));
        }
    }
}
