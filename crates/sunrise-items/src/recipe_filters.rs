//! Recipe filters: data files that remove recipes, or swap one of their
//! inputs or outputs, by what the recipes are rather than by id.
//!
//! A file `data/<ns>/recipe_filter/<path>.json` holds `{"filters": [...]}`.
//! Each filter has match keys, all of which must hold (none matches every
//! recipe), and exactly one action:
//! - `id`: the recipe id, `*` matching any run of characters
//!   (`minecraft:*_planks`; a glob may leave out the colon, `*_planks`, and is
//!   matched against the whole id);
//! - `type`: the recipe's `type`, with the same `*`;
//! - `namespace`: the recipe id's namespace (`gtceu`);
//! - `input`: an item id or `#tag` among the recipe's inputs (without a
//!   namespace, `stick` or `#logs`, it is `minecraft`'s, and so is a recipe's own
//!   bare item string);
//! - `output`: an item id or `#tag` among its outputs (under `result`,
//!   `results`, `output` or `outputs`);
//! - `remove: true`, or `replace_input` / `replace_output`
//!   `{"from": ..., "to": ...}`, which swaps every input (or output) that is
//!   `from` for `to`.
//!
//! Filters run on each recipe after the data packs are merged and its load
//! conditions held, so they see the final set and reach every recipe type,
//! mods' own included: they work on the recipe's JSON. Files apply in id
//! order, each file's filters in order. A pack's file replaces a file of the
//! same id, as any data file does. A filter with an unknown key, an invalid
//! reference or no action is skipped with a warning, so a typo never matches
//! every recipe. Each entry is read into the typed values the mod API
//! publishes (`RecipeFilter`); matching and application stay here.
use mod_vocab::{Namespace, RecipeAction, RecipeFilter, RecipeItem, RecipePattern, RecipeSelector};
use serde_json::Value;
use std::path::Path;
use sunrise_world::loot::PackOverlay;

/// The keys under which a recipe lists what it makes.
const OUTPUT_KEYS: [&str; 4] = ["result", "results", "output", "outputs"];
/// Keys whose strings are never items: a type, a group, a category, either loader's load
/// conditions.
const NOT_ITEMS: [&str; 5] = [
    "type",
    "group",
    "category",
    sunrise_world::conditions::NEOFORGE_KEY,
    sunrise_world::conditions::FABRIC_KEY,
];

/// Every recipe filter of a load, in the order they apply.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RecipeFilters {
    filters: Vec<RecipeFilter>,
}

impl RecipeFilters {
    /// The filters of the content root's mods (`data/<ns>/recipe_filter/`)
    /// with the world's packs' files over them.
    pub fn load(root: &Path, overlay: &PackOverlay) -> Self {
        let mut files: std::collections::BTreeMap<String, Vec<u8>> = Default::default(); // LOOKUP
        for ns in crate::content_namespaces::namespaces(root) {
            let dir = root.join("data").join(&ns).join("recipe_filter");
            read_dir(&dir, &format!("{ns}:"), &mut files);
        }
        for (id, versions) in overlay.kind("recipe_filter") {
            files.insert(id.to_owned(), PackOverlay::top(versions).to_vec());
        }
        Self::parse(files, overlay.conditions)
    }

    fn parse(
        files: std::collections::BTreeMap<String, Vec<u8>>, // LOOKUP
        conditions: &sunrise_world::conditions::LoadConditions,
    ) -> Self {
        Self::parse_with_warnings(files, conditions, &mut |warning| log::warn!("{warning}"))
    }

    fn parse_with_warnings(
        files: std::collections::BTreeMap<String, Vec<u8>>, // LOOKUP
        conditions: &sunrise_world::conditions::LoadConditions,
        warn: &mut dyn FnMut(String),
    ) -> Self {
        let mut filters = Vec::new();
        for (file, bytes) in files {
            let mut v: Value = match serde_json::from_slice(&bytes) {
                Ok(v) => v,
                Err(e) => {
                    warn(format!("Sunrise: recipe filter {file} not loaded: {e}"));
                    continue;
                }
            };
            if !conditions.allows_id(&v, "recipe_filter", &file) {
                continue;
            }
            let Some(entries) = v.get_mut("filters").and_then(Value::as_array_mut) else {
                continue;
            };
            conditions.filter_list_id(entries, "recipe_filter", &file, |i, f| {
                match parse_filter(f) {
                    Ok(f) => filters.push(f),
                    Err(e) => warn(format!("Sunrise: recipe filter {file} #{i} skipped: {e}")),
                }
            });
        }
        Self { filters }
    }

    pub fn is_empty(&self) -> bool {
        self.filters.is_empty()
    }

    /// Runs the filters over recipe `id` (`ns:path`): false when one removes
    /// it, else `recipe` with every swap applied.
    pub fn apply(&self, id: &str, recipe: &mut Value) -> bool {
        for filter in &self.filters {
            if !matches(filter.selector(), id, recipe) {
                continue;
            }
            match filter.action() {
                RecipeAction::Remove => return false,
                RecipeAction::ReplaceInput { from, to } => replace(recipe, from, to, false),
                RecipeAction::ReplaceOutput { from, to } => replace(recipe, from, to, true),
                _ => {}
            }
        }
        true
    }
}

fn read_dir(dir: &Path, prefix: &str, out: &mut std::collections::BTreeMap<String, Vec<u8>>) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if path.is_dir() {
            read_dir(&path, &format!("{prefix}{name}/"), out);
        } else if let Some(stem) = name.strip_suffix(".json")
            && let Ok(bytes) = std::fs::read(&path)
        {
            out.insert(format!("{prefix}{stem}"), bytes);
        }
    }
}

/// Read one JSON entry into its typed selector and action. A refusal names
/// the field, so a skipped filter is fixable from the log line.
fn parse_filter(v: &Value) -> Result<RecipeFilter, String> {
    let obj = v.as_object().ok_or("not an object")?;
    let text = |k: &str| -> Result<Option<String>, String> {
        match obj.get(k) {
            None => Ok(None),
            Some(Value::String(s)) => Ok(Some(s.clone())),
            Some(_) => Err(format!("`{k}` is not a string")),
        }
    };
    let swap = |k: &str| -> Result<Option<(RecipeItem, RecipeItem)>, String> {
        let Some(s) = obj.get(k) else {
            return Ok(None);
        };
        match (s["from"].as_str(), s["to"].as_str()) {
            (Some(from), Some(to)) => Ok(Some((
                RecipeItem::parse(from).map_err(|e| format!("`{k}.from`: {e}"))?,
                RecipeItem::parse(to).map_err(|e| format!("`{k}.to`: {e}"))?,
            ))),
            _ => Err(format!("`{k}` needs `from` and `to` strings")),
        }
    };
    for k in obj.keys() {
        if !matches!(
            k.as_str(),
            "id" | "type"
                | "namespace"
                | "input"
                | "output"
                | "remove"
                | "replace_input"
                | "replace_output"
        ) {
            return Err(format!("unknown key `{k}`"));
        }
    }
    let mut actions = Vec::new();
    match obj.get("remove") {
        None | Some(Value::Bool(false)) => {}
        Some(Value::Bool(true)) => actions.push(RecipeAction::Remove),
        Some(_) => return Err("`remove` is not a boolean".into()),
    }
    if let Some((from, to)) = swap("replace_input")? {
        actions.push(RecipeAction::ReplaceInput { from, to });
    }
    if let Some((from, to)) = swap("replace_output")? {
        actions.push(RecipeAction::ReplaceOutput { from, to });
    }
    let [action] = <[RecipeAction; 1]>::try_from(actions)
        .map_err(|_| "needs exactly one of `remove`, `replace_input`, `replace_output`")?;

    let mut selector = RecipeSelector::new();
    if let Some(id) = text("id")? {
        selector = selector.with_id(RecipePattern::parse(&id).map_err(|e| format!("`id`: {e}"))?);
    }
    if let Some(kind) = text("type")? {
        selector =
            selector.with_kind(RecipePattern::parse(&kind).map_err(|e| format!("`type`: {e}"))?);
    }
    if let Some(namespace) = text("namespace")? {
        selector = selector
            .with_namespace(Namespace::parse(&namespace).map_err(|e| format!("`namespace`: {e}"))?);
    }
    if let Some(input) = text("input")? {
        selector =
            selector.with_input(RecipeItem::parse(&input).map_err(|e| format!("`input`: {e}"))?);
    }
    if let Some(output) = text("output")? {
        selector =
            selector.with_output(RecipeItem::parse(&output).map_err(|e| format!("`output`: {e}"))?);
    }
    Ok(RecipeFilter::new(selector, action))
}

/// Whether every criterion of `selector` holds for recipe `id` and its JSON.
fn matches(selector: &RecipeSelector, id: &str, recipe: &Value) -> bool {
    selector.id().is_none_or(|p| glob(p.as_str(), id))
        && selector
            .kind()
            .is_none_or(|p| glob(p.as_str(), recipe["type"].as_str().unwrap_or("")))
        && selector
            .namespace()
            .is_none_or(|ns| id.split_once(':').is_some_and(|(n, _)| n == ns.as_str()))
        && selector
            .input()
            .is_none_or(|i| contains(recipe, i, false, false))
        && selector
            .output()
            .is_none_or(|o| contains(recipe, o, false, true))
}

/// `pattern` with `*` as any run of characters, against `s`.
fn glob(pattern: &str, s: &str) -> bool {
    let mut parts = pattern.split('*');
    let first = parts.next().unwrap_or("");
    let Some(mut rest) = s.strip_prefix(first) else {
        return false;
    };
    let parts: Vec<&str> = parts.collect();
    let Some((last, middle)) = parts.split_last() else {
        return rest.is_empty();
    };
    for part in middle {
        match rest.find(part) {
            Some(at) => rest = &rest[at + part.len()..],
            None => return false,
        }
    }
    rest.len() >= last.len() && rest.ends_with(last)
}

/// Top-level input keys whose direct values hold item or tag references.
const INPUT_KEYS: [&str; 13] = [
    "ingredient",
    "ingredients",
    "input",
    "inputs",
    "base",
    "addition",
    "template",
    "material",
    "map",
    "back",
    "left",
    "right",
    "front",
];
/// Object fields inside an item/ingredient slot that directly hold item or tag references.
const ITEM_FIELDS: [&str; 3] = ["id", "item", "tag"];
/// Object fields inside a slot that wrap nested item or ingredient containers.
const NESTED_SLOT_KEYS: [&str; 3] = ["ingredient", "ingredients", "items"];

#[derive(Clone, Copy, PartialEq, Eq)]
enum WalkCtx {
    Root,
    ShapedKeyMap,
    ItemSlot,
    ItemField,
    ModOther,
}

/// Whether `s` at `key` matches `item`, normalizing bare names only when `allow_bare` holds.
fn references(key: Option<&str>, allow_bare: bool, s: &str, item: &RecipeItem) -> bool {
    let id = item.identifier().as_str();
    let same = |reference: &str| match reference.split_once(':') {
        Some(_) => reference == id,
        None => allow_bare && id.strip_prefix("minecraft:") == Some(reference),
    };
    if item.is_tag() {
        (key == Some("tag") && same(s)) || s.strip_prefix('#').is_some_and(same)
    } else {
        key != Some("tag") && same(s)
    }
}

fn child_ctx(ctx: WalkCtx, k: &str, inside: bool) -> Option<(WalkCtx, bool)> {
    if NOT_ITEMS.contains(&k) || k == "pattern" || k == "components" {
        return None;
    }
    let next_inside = inside || OUTPUT_KEYS.contains(&k);
    let next_ctx = match ctx {
        WalkCtx::Root => {
            if k == "key" {
                WalkCtx::ShapedKeyMap
            } else if OUTPUT_KEYS.contains(&k) || INPUT_KEYS.contains(&k) {
                WalkCtx::ItemSlot
            } else {
                WalkCtx::ModOther
            }
        }
        WalkCtx::ShapedKeyMap => WalkCtx::ItemSlot,
        WalkCtx::ItemSlot | WalkCtx::ItemField => {
            if ITEM_FIELDS.contains(&k) {
                WalkCtx::ItemField
            } else if NESTED_SLOT_KEYS.contains(&k) {
                WalkCtx::ItemSlot
            } else {
                WalkCtx::ModOther
            }
        }
        WalkCtx::ModOther => {
            if k == "item" || k == "tag" {
                WalkCtx::ItemField
            } else {
                WalkCtx::ModOther
            }
        }
    };
    Some((next_ctx, next_inside))
}

/// Whether `item` is among `v`'s inputs (`outputs` false) or outputs (`outputs` true).
fn contains(v: &Value, item: &RecipeItem, inside: bool, outputs: bool) -> bool {
    fn walk(
        v: &Value,
        key: Option<&str>,
        ctx: WalkCtx,
        item: &RecipeItem,
        inside: bool,
        outputs: bool,
    ) -> bool {
        match v {
            Value::String(s) => {
                let allow_bare = matches!(ctx, WalkCtx::ItemSlot | WalkCtx::ItemField);
                inside == outputs && references(key, allow_bare, s, item)
            }
            Value::Array(a) => a.iter().any(|v| walk(v, key, ctx, item, inside, outputs)),
            Value::Object(o) => o.iter().any(|(k, v)| {
                child_ctx(ctx, k.as_str(), inside).is_some_and(|(next_ctx, next_inside)| {
                    walk(v, Some(k), next_ctx, item, next_inside, outputs)
                })
            }),
            _ => false,
        }
    }
    walk(v, None, WalkCtx::Root, item, inside, outputs)
}

/// Swaps every input (`outputs` false) or output that is `from` for `to`.
fn replace(v: &mut Value, from: &RecipeItem, to: &RecipeItem, outputs: bool) {
    fn walk(
        v: &mut Value,
        key: Option<&str>,
        ctx: WalkCtx,
        from: &RecipeItem,
        to: &RecipeItem,
        inside: bool,
        outputs: bool,
    ) {
        match v {
            Value::String(s) => {
                let allow_bare = matches!(ctx, WalkCtx::ItemSlot | WalkCtx::ItemField);
                if inside == outputs && references(key, allow_bare, s, from) {
                    // A `tag` key holds the tag without its `#`.
                    *s = if to.is_tag() {
                        if key == Some("tag") {
                            to.identifier().as_str().to_owned()
                        } else {
                            format!("#{}", to.identifier().as_str())
                        }
                    } else {
                        to.identifier().as_str().to_owned()
                    };
                }
            }
            Value::Array(a) => a
                .iter_mut()
                .for_each(|v| walk(v, key, ctx, from, to, inside, outputs)),
            Value::Object(o) => {
                for (k, v) in o.iter_mut() {
                    if let Some((next_ctx, next_inside)) = child_ctx(ctx, k.as_str(), inside) {
                        walk(v, Some(k), next_ctx, from, to, next_inside, outputs);
                    }
                }
            }
            _ => {}
        }
    }
    walk(v, None, WalkCtx::Root, from, to, false, outputs)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn filters(v: Value) -> RecipeFilters {
        RecipeFilters::parse(
            [("test:f".to_owned(), v.to_string().into_bytes())].into(),
            &sunrise_world::conditions::LoadConditions::vanilla(),
        )
    }

    #[test]
    fn globs_match_runs() {
        assert!(glob("minecraft:*_planks", "minecraft:oak_planks"));
        assert!(glob("*", "anything"));
        assert!(glob("a*b*c", "a-x-b-y-c"));
        assert!(!glob("a*b*c", "a-x-c"));
        assert!(!glob("minecraft:oak", "minecraft:oak_planks"));
        assert!(glob("*:oak_*", "mod:oak_log"));
        assert!(!glob("ab*ba", "aba"));
    }

    #[test]
    fn remove_by_id_type_and_items() {
        let planks = json!({"type": "minecraft:crafting_shapeless",
            "ingredients": ["#minecraft:oak_logs"], "result": {"id": "minecraft:oak_planks", "count": 4}});
        let f = filters(json!({"filters": [{"id": "minecraft:*_planks", "remove": true}]}));
        assert!(!f.apply("minecraft:oak_planks", &mut planks.clone()));
        assert!(f.apply("minecraft:stick", &mut planks.clone()));
        // The input and output keys look on their own side only.
        let f = filters(json!({"filters": [{"output": "#minecraft:oak_logs", "remove": true}]}));
        assert!(f.apply("x:y", &mut planks.clone()));
        let f = filters(json!({"filters": [{"input": "#minecraft:oak_logs",
            "type": "minecraft:crafting_*", "remove": true}]}));
        assert!(!f.apply("x:y", &mut planks.clone()));
        let f = filters(
            json!({"filters": [{"output": "minecraft:oak_planks", "type": "minecraft:smelting", "remove": true}]}),
        );
        assert!(f.apply("x:y", &mut planks.clone()));
    }

    /// Forms the loader took before the typed filters, kept (#7169): a glob without a colon
    /// is matched against the whole id, and an item or tag without a namespace is
    /// `minecraft`'s, matching a recipe's bare or namespaced reference alike.
    #[test]
    fn colonless_globs_and_bare_items_load_and_apply() {
        let planks = json!({"type": "minecraft:crafting_shapeless",
            "ingredients": ["#minecraft:oak_logs"], "result": {"id": "minecraft:oak_planks", "count": 4}});
        let f = filters(json!({"filters": [{"id": "*_planks", "remove": true}]}));
        assert!(!f.is_empty(), "the colonless glob loads");
        assert!(!f.apply("minecraft:oak_planks", &mut planks.clone()));
        assert!(!f.apply("mymod:ash_planks", &mut planks.clone()));
        assert!(f.apply("minecraft:stick", &mut planks.clone()));

        let bare = json!({"type": "minecraft:crafting_shaped", "pattern": ["#"], "key": {"#": "stick"},
            "result": {"id": "minecraft:ladder"}});
        let full = json!({"type": "minecraft:crafting_shaped", "pattern": ["#"], "key": {"#": "minecraft:stick"},
            "result": {"id": "minecraft:ladder"}});
        let other = json!({"type": "minecraft:crafting_shaped", "pattern": ["#"], "key": {"#": "mymod:stick"},
            "result": {"id": "minecraft:ladder"}});
        let f = filters(json!({"filters": [{"input": "stick", "remove": true}]}));
        assert!(!f.is_empty(), "the bare item loads");
        assert!(!f.apply("x:a", &mut bare.clone()));
        assert!(!f.apply("x:b", &mut full.clone()));
        assert!(
            f.apply("x:c", &mut other.clone()),
            "another namespace's stick is not it"
        );

        // A bare operand swaps a bare or a namespaced reference, writing the full id.
        let f = filters(json!({"filters": [
            {"replace_input": {"from": "stick", "to": "#logs"}}
        ]}));
        let mut swapped = bare.clone();
        assert!(f.apply("x:a", &mut swapped));
        assert_eq!(swapped["key"]["#"], "#minecraft:logs");
        let mut swapped = full.clone();
        assert!(f.apply("x:b", &mut swapped));
        assert_eq!(swapped["key"]["#"], "#minecraft:logs");
        let mut untouched = other.clone();
        assert!(f.apply("x:c", &mut untouched));
        assert_eq!(untouched["key"]["#"], "mymod:stick");

        // A shaped pattern row holds symbols, never bare item references.
        let bow = json!({"type": "minecraft:crafting_shaped",
            "pattern": [" bo", "b w", " bo"],
            "key": {"b": "minecraft:stick", "o": "minecraft:string", "w": "minecraft:bow"},
            "result": {"id": "minecraft:crossbow"}});
        let row = json!({"type": "minecraft:crafting_shaped",
            "pattern": ["bow"],
            "key": {"b": "minecraft:stick", "o": "minecraft:string", "w": "minecraft:iron_ingot"},
            "result": {"id": "minecraft:crossbow"}});
        let f = filters(json!({"filters": [{"input": "minecraft:bow", "remove": true}]}));
        assert!(
            f.apply("x:row", &mut row.clone()),
            "a pattern row is not an input"
        );
        assert!(
            !f.apply("x:bow", &mut bow.clone()),
            "the real ingredient is"
        );
        let f = filters(json!({"filters": [
            {"replace_input": {"from": "minecraft:bow", "to": "minecraft:stick"}}
        ]}));
        let mut kept = row.clone();
        assert!(f.apply("x:row", &mut kept));
        assert_eq!(kept, row, "nothing in the row is rewritten");

        // Stack components are metadata and must never match or be rewritten as recipe items.
        let with_components = json!({
            "type": "minecraft:crafting_shapeless",
            "ingredients": ["minecraft:paper"],
            "result": {"id": "minecraft:paper", "components": {"minecraft:custom_data": {"id": "stick", "x": "stick"}}}
        });
        let f = filters(json!({"filters": [{"output": "minecraft:stick", "remove": true}]}));
        assert!(f.apply("x:comp", &mut with_components.clone()));
        let f = filters(json!({"filters": [
            {"replace_output": {"from": "stick", "to": "minecraft:diamond"}}
        ]}));
        let mut comp_kept = with_components.clone();
        assert!(f.apply("x:comp", &mut comp_kept));
        assert_eq!(comp_kept, with_components);
        let f = filters(json!({"filters": [
            {"replace_output": {"from": "paper", "to": "minecraft:diamond"}}
        ]}));
        let mut comp_swapped = with_components.clone();
        assert!(f.apply("x:comp", &mut comp_swapped));
        assert_eq!(comp_swapped["result"]["id"], "minecraft:diamond");
        assert_eq!(
            comp_swapped["result"]["components"],
            with_components["result"]["components"]
        );

        // Serializer-specific bare ingredients (`map`, pot sides) and multi-output containers match.
        let mut map_ext = json!({
            "type": "minecraft:crafting_special_mapextending",
            "map": "#extendable_maps",
            "material": "paper",
            "result": {"id": "minecraft:filled_map"}
        });
        let f = filters(json!({"filters": [{"input": "#extendable_maps", "remove": true}]}));
        assert!(!f.apply("x:map", &mut map_ext.clone()));
        let f = filters(json!({"filters": [
            {"replace_input": {"from": "#extendable_maps", "to": "#minecraft:maps"}}
        ]}));
        assert!(f.apply("x:map", &mut map_ext));
        assert_eq!(map_ext["map"], "#minecraft:maps");

        let mut pot = json!({
            "type": "minecraft:crafting_decorated_pot",
            "back": "brick", "left": "brick", "right": "brick", "front": "mymod:brick",
            "result": {"id": "minecraft:decorated_pot"}
        });
        let f = filters(json!({"filters": [
            {"replace_input": {"from": "brick", "to": "minecraft:clay_ball"}}
        ]}));
        assert!(f.apply("x:pot", &mut pot));
        assert_eq!(pot["back"], "minecraft:clay_ball");
        assert_eq!(pot["front"], "mymod:brick");

        let mut multi_out = json!({"type": "mymod:press", "outputs": ["stick", "mymod:stick"]});
        let f = filters(json!({"filters": [{"output": "stick", "remove": true}]}));
        assert!(!f.apply("x:multi", &mut multi_out.clone()));
        let f = filters(json!({"filters": [
            {"replace_output": {"from": "stick", "to": "minecraft:blaze_rod"}}
        ]}));
        assert!(f.apply("x:multi", &mut multi_out));
        assert_eq!(multi_out["outputs"][0], "minecraft:blaze_rod");
        assert_eq!(multi_out["outputs"][1], "mymod:stick");

        let mut brew = json!({"type": "minecraft:brewing", "output": "stick"});
        assert!(f.apply("x:brew", &mut brew));
        assert_eq!(brew["output"], "minecraft:blaze_rod");
    }

    #[test]
    fn a_bare_star_pattern_matches_every_recipe() {
        let f = filters(json!({"filters": [{"id": "*", "remove": true}]}));
        assert!(!f.apply("minecraft:stick", &mut json!({})));
        let f = filters(json!({"filters": [{"type": "*", "remove": true}]}));
        assert!(!f.apply("mymod:any", &mut json!({"type": "gtceu:macerator"})));
    }

    #[test]
    fn remove_by_namespace() {
        let f = filters(json!({"filters": [{"namespace": "gtceu", "remove": true}]}));
        assert!(!f.apply("gtceu:macerator/iron", &mut json!({})));
        assert!(f.apply("minecraft:stick", &mut json!({})));
        // A namespace is not a path prefix: `gtceu_extra` is another namespace.
        assert!(f.apply("gtceu_extra:machine", &mut json!({})));
    }

    #[test]
    fn swaps_reach_mod_types_and_tag_objects() {
        let mut machine = json!({"type": "gtceu:macerator",
            "inputs": {"item": [{"tag": "c:ingots/iron"}, "minecraft:iron_ingot"]},
            "outputs": {"item": ["minecraft:iron_ingot"]}});
        let f = filters(json!({"filters": [
            {"replace_input": {"from": "#c:ingots/iron", "to": "#c:ingots/gold"}},
            {"type": "gtceu:*", "replace_output": {"from": "minecraft:iron_ingot", "to": "gtceu:iron_dust"}}
        ]}));
        assert!(f.apply("gtceu:macerator/iron", &mut machine));
        assert_eq!(machine["inputs"]["item"][0]["tag"], "c:ingots/gold");
        // Only outputs were swapped for the item: the input stays.
        assert_eq!(machine["inputs"]["item"][1], "minecraft:iron_ingot");
        assert_eq!(machine["outputs"]["item"][0], "gtceu:iron_dust");
        // `type` is never an item.
        assert_eq!(machine["type"], "gtceu:macerator");
    }

    #[test]
    fn bad_filters_are_skipped_not_widened() {
        let f = filters(json!({"filters": [
            {"Id": "minecraft:stick", "remove": true},
            {"id": "minecraft:stick"},
            {"remove": true, "replace_input": {"from": "a:b", "to": "c:d"}},
            {"replace_input": {"from": "a:b"}},
            {"namespace": "MyMod", "remove": true},
            // An id without a colon or a glob could never match a namespaced id.
            {"id": "stick", "remove": true},
            {"output": "#", "remove": true}
        ]}));
        assert!(f.is_empty());
        assert!(
            RecipeFilters::parse(
                [("t:f".to_owned(), b"{nope".to_vec())].into(),
                &sunrise_world::conditions::LoadConditions::vanilla(),
            )
            .is_empty()
        );
    }

    #[test]
    fn packs_replace_a_mods_file_and_files_apply_in_id_order() {
        let root =
            std::env::temp_dir().join(format!("sunrise-recipe-filters-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let dir = root.join("data/mymod/recipe_filter");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            root.join(crate::content_namespaces::MARKER),
            json!(["mymod"]).to_string(),
        )
        .unwrap();
        let remove_sticks = json!({"filters": [{"id": "*_stick", "remove": true}]});
        std::fs::write(dir.join("a.json"), remove_sticks.to_string()).unwrap();
        let swap = json!({"filters": [{"replace_output": {"from": "stone", "to": "dirt"}}]});
        std::fs::write(dir.join("b.json"), swap.to_string()).unwrap();
        let mut stone = json!({"type": "minecraft:smelting", "ingredient": "minecraft:cobblestone", "result": {"id": "stone"}});
        let f = RecipeFilters::load(&root, &PackOverlay::NONE);
        assert!(!f.apply("minecraft:oak_stick", &mut json!({})));
        assert!(f.apply("minecraft:stone", &mut stone));
        assert_eq!(stone["result"]["id"], "minecraft:dirt");
        // A pack's file of the same id replaces the mod's: sticks stay.
        let files = vec![(
            "recipe_filter/mymod:a".to_owned(),
            vec![json!({"filters": []}).to_string().into_bytes()],
        )];
        let f = RecipeFilters::load(&root, &PackOverlay::new(&files));
        assert!(f.apply("minecraft:oak_stick", &mut json!({})));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn recipe_filters_evaluate_load_conditions_on_winning_files() {
        let root = std::env::temp_dir().join(format!(
            "sunrise-recipe-filters-cond-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let dir = root.join("data/mymod/recipe_filter");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            root.join(crate::content_namespaces::MARKER),
            json!(["mymod"]).to_string(),
        )
        .unwrap();
        // Guarded by neoforge:mod_loaded("chemlib").
        let guarded = json!({
            "neoforge:conditions": [{"type": "neoforge:mod_loaded", "modid": "chemlib"}],
            "filters": [{"id": "minecraft:stick", "remove": true}]
        });
        std::fs::write(dir.join("guarded.json"), guarded.to_string()).unwrap();
        // Unconditional baseline overridden by a higher pack whose condition fails:
        // the failing higher pack must omit the filter without uncovering the baseline.
        let base = json!({
            "filters": [{"id": "minecraft:bowl", "remove": true}]
        });
        std::fs::write(dir.join("overridden.json"), base.to_string()).unwrap();
        let files = vec![(
            "recipe_filter/mymod:overridden".to_owned(),
            vec![
                json!({
                    "neoforge:conditions": [{"type": "neoforge:mod_loaded", "modid": "absent"}],
                    "filters": [{"id": "minecraft:bowl", "remove": true}]
                })
                .to_string()
                .into_bytes(),
            ],
        )];

        let with_chemlib = sunrise_world::conditions::LoadConditions::new(["chemlib"]);
        let overlay = PackOverlay {
            conditions: &with_chemlib,
            files: &files,
            ..PackOverlay::default()
        };
        let loaded = RecipeFilters::load(&root, &overlay);
        assert!(
            !loaded.apply("minecraft:stick", &mut json!({})),
            "guarded filter must run when chemlib is loaded"
        );
        assert!(
            loaded.apply("minecraft:bowl", &mut json!({})),
            "failing higher override must not uncover lower filter"
        );

        let without_chemlib = sunrise_world::conditions::LoadConditions::vanilla();
        let overlay_off = PackOverlay {
            conditions: &without_chemlib,
            files: &files,
            ..PackOverlay::default()
        };
        let loaded_off = RecipeFilters::load(&root, &overlay_off);
        assert!(
            loaded_off.apply("minecraft:stick", &mut json!({})),
            "guarded filter must be omitted when chemlib is absent"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn recipe_filter_list_elements_evaluate_conditions_and_report_unknown_ids() {
        let files = vec![(
            "recipe_filter/mymod:elements".to_owned(),
            vec![
                json!({
                    "filters": [
                        {
                            "neoforge:conditions": [{"type": "neoforge:mod_loaded", "modid": "chemlib"}],
                            "id": "minecraft:stick",
                            "remove": true
                        },
                        {
                            "neoforge:conditions": [{"type": "neoforge:mod_loaded", "modid": "absent"}],
                            "id": "minecraft:bowl",
                            "remove": true
                        }
                    ]
                })
                .to_string()
                .into_bytes(),
            ],
        )];
        let root = std::env::temp_dir().join(format!(
            "sunrise-recipe-filter-elements-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let cond = sunrise_world::conditions::LoadConditions::new(["chemlib"]);
        let overlay = PackOverlay {
            conditions: &cond,
            files: &files,
            ..PackOverlay::default()
        };
        let loaded = RecipeFilters::load(&root, &overlay);
        assert!(cond.check_errors().is_ok());
        assert!(!loaded.apply("minecraft:stick", &mut json!({})));
        assert!(loaded.apply("minecraft:bowl", &mut json!({})));

        let bad_files = vec![(
            "recipe_filter/mymod:bad_element".to_owned(),
            vec![
                json!({
                    "filters": [{
                        "neoforge:conditions": [{"type": "unknown:elem_cond"}],
                        "id": "minecraft:stick",
                        "remove": true
                    }]
                })
                .to_string()
                .into_bytes(),
            ],
        )];
        let bad_cond = sunrise_world::conditions::LoadConditions::new(["chemlib"]);
        let bad_overlay = PackOverlay {
            conditions: &bad_cond,
            files: &bad_files,
            ..PackOverlay::default()
        };
        let _ = RecipeFilters::load(&root, &bad_overlay);
        let err = bad_cond.check_errors().unwrap_err();
        assert!(
            err.contains("data/mymod/recipe_filter/bad_element.json#0")
                && err.contains("unknown:elem_cond"),
            "{err}"
        );

        // When element #0 is conditionally omitted and element #1 is malformed, the parse warning
        // still reports original index #1 rather than the compacted index #0.
        let mut warn_files = std::collections::BTreeMap::new();
        warn_files.insert(
            "mymod:omitted_first".to_owned(),
            json!({
                "filters": [
                    {
                        "neoforge:conditions": [{"type": "neoforge:mod_loaded", "modid": "absent"}],
                        "id": "minecraft:stick",
                        "remove": true
                    },
                    {
                        "bogus_key": "nope",
                        "remove": true
                    }
                ]
            })
            .to_string()
            .into_bytes(),
        );
        let warn_cond = sunrise_world::conditions::LoadConditions::new(["chemlib"]);
        let mut warnings = Vec::new();
        let parsed = RecipeFilters::parse_with_warnings(warn_files, &warn_cond, &mut |w| {
            warnings.push(w);
        });
        assert!(parsed.is_empty());
        assert!(warn_cond.check_errors().is_ok());
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(
            warnings[0].contains("mymod:omitted_first #1")
                && warnings[0].contains("unknown key `bogus_key`"),
            "{}",
            warnings[0]
        );
    }
}
