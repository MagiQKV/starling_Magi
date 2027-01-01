//! Item predicate matching shared by filtered loot functions and block-entity component checks.
use super::access::LootError;
use super::{LootExplorationView, LootStackAccess, LootToolAccess, custom_data_matches, number};
use serde_json::Value;
use sunrise_core::nbt::{Compound, Tag};

/// `IntRange`-shaped bounds read off JSON: absent holds, a number is exact, `min` and `max` bound it.
fn int_bounds(v: &Value, value: i32) -> bool {
    let read = |v: &Value| v.as_number().map(number::int_value);
    match v {
        Value::Null => true,
        Value::Number(n) => number::int_value(n) == i64::from(value),
        Value::Object(o) => {
            o.get("min")
                .and_then(read)
                .is_none_or(|m| i64::from(value) >= m)
                && o.get("max")
                    .and_then(read)
                    .is_none_or(|m| i64::from(value) <= m)
        }
        _ => false,
    }
}

/// A stack read from saved components, with only what an item predicate looks at.
pub(super) struct ComponentStack {
    item: String,
    count: i32,
    map: bool,
    enchantments: Vec<(String, i32)>,
    components: Vec<(String, Option<Tag>)>,
}

impl ComponentStack {
    pub(super) fn new(item: &str, count: i32, components: &Compound) -> Self {
        Self {
            item: item.to_owned(),
            count,
            map: components.contains_key(&"minecraft:map_id".into()),
            enchantments: enchantment_levels(components.get_str("minecraft:enchantments")),
            components: components
                .iter()
                .map(|(id, value)| {
                    let id = id.to_string_lossy();
                    match id.strip_prefix('!') {
                        Some(removed) => (removed.to_owned(), None),
                        None => (id, Some(value.clone())),
                    }
                })
                .collect(),
        }
    }
}

impl LootToolAccess for ComponentStack {
    fn item_id(&self) -> &str {
        &self.item
    }

    fn enchantment_at(&self, index: usize) -> Option<(&str, i32)> {
        self.enchantments
            .get(index)
            .map(|(id, level)| (id.as_str(), *level))
    }
}

impl LootStackAccess for ComponentStack {
    fn count(&self) -> i32 {
        self.count
    }

    fn damage(&self) -> i32 {
        0
    }

    fn map(&self) -> bool {
        self.map
    }

    fn components(&self) -> &[(String, Option<Tag>)] {
        &self.components
    }

    fn enchantments(&self) -> &[(String, i32)] {
        &self.enchantments
    }

    fn potion(&self) -> Option<&str> {
        None
    }

    fn stew_effects(&self) -> &[(String, i32)] {
        &[]
    }

    fn ominous_amplifier(&self) -> Option<i32> {
        None
    }

    fn exploration(&self) -> Option<LootExplorationView<'_>> {
        None
    }

    fn names(&self) -> &[(String, Value)] {
        &[]
    }
}

/// A stored stack's effective components: its item's prototype under its patch.
pub type Template<'a> = &'a dyn Fn(&str, &[(String, Option<Tag>)]) -> Compound;

/// Match a candidate; `effective` answers its prototype-plus-patch components.
pub fn matches(
    predicate: &Value,
    stack: &dyn LootStackAccess,
    effective: &dyn Fn(&dyn LootStackAccess) -> Result<Compound, LootError>,
    template: Template<'_>,
    contains_tag: impl Fn(&str, &str, &str) -> bool,
) -> Result<bool, LootError> {
    if !item_and_count_hold(predicate, stack, &contains_tag) {
        return Ok(false);
    }
    if !tests_components(predicate) {
        return Ok(true);
    }
    if super::pool::stack_is_empty(stack) {
        return Ok(components_hold(predicate, stack, template, &contains_tag));
    }
    let count = super::pool::stack_count(stack);
    let mut own = ComponentStack::new(stack.item_id(), count, &effective(stack)?);
    own.map |= stack.map();
    Ok(components_hold(predicate, &own, template, &contains_tag))
}

/// `ItemPredicate.test` over a stack whose `components` are already its effective ones.
pub fn matches_effective(
    predicate: &Value,
    stack: &dyn LootStackAccess,
    template: Template<'_>,
    contains_tag: impl Fn(&str, &str, &str) -> bool,
) -> bool {
    item_and_count_hold(predicate, stack, &contains_tag)
        && components_hold(predicate, stack, template, &contains_tag)
}

fn item_and_count_hold(
    predicate: &Value,
    stack: &dyn LootStackAccess,
    contains_tag: &dyn Fn(&str, &str, &str) -> bool,
) -> bool {
    (predicate["items"].is_null()
        || in_set("item", &predicate["items"], stack.item_id(), contains_tag))
        && int_bounds(&predicate["count"], super::pool::stack_count(stack))
}

fn tests_components(predicate: &Value) -> bool {
    ["components", "predicates"].iter().any(|key| {
        predicate[*key]
            .as_object()
            .is_some_and(|map| !map.is_empty())
    })
}

/// `matches` for a stored stack, reading its components only once item and count hold.
fn stored_matches(
    predicate: &Value,
    stack: &ComponentStack,
    template: Template<'_>,
    contains_tag: &dyn Fn(&str, &str, &str) -> bool,
) -> bool {
    if !item_and_count_hold(predicate, stack, contains_tag) {
        return false;
    }
    if !tests_components(predicate) {
        return true;
    }
    let effective = template(&stack.item, &stack.components);
    let own = ComponentStack::new(&stack.item, stack.count, &effective);
    components_hold(predicate, &own, template, contains_tag)
}

/// `DataComponentMatchers.test` over effective components.
fn components_hold(
    predicate: &Value,
    stack: &dyn LootStackAccess,
    template: Template<'_>,
    contains_tag: &dyn Fn(&str, &str, &str) -> bool,
) -> bool {
    let exact = &predicate["components"];
    if !exact.is_null() {
        let have = super::copy::stack_components(None, stack.components());
        if !super::exact_components_match(exact, &have) {
            return false;
        }
    }
    let predicates = &predicate["predicates"];
    if predicates.get("minecraft:map_id").is_some() && !stack.map() {
        return false;
    }
    if let Some(pattern) = predicates.get("minecraft:custom_data") {
        let data = stack
            .components()
            .iter()
            .rev()
            .find(|(id, _)| id == "minecraft:custom_data")
            .and_then(|(_, value)| value.as_ref());
        let data = match data {
            Some(Tag::Compound(data)) => Some(data),
            _ => None,
        };
        if !custom_data_matches(pattern, data) {
            return false;
        }
    }
    if let Some(container) = predicates.get("minecraft:container")
        && !container_matches(&container["items"], stack, template, contains_tag)
    {
        return false;
    }
    let enchantments = stack.enchantments();
    predicates["minecraft:enchantments"]
        .as_array()
        .into_iter()
        .flatten()
        .all(|entry| {
            if entry["enchantments"].is_null() {
                enchantments
                    .iter()
                    .any(|(_, level)| int_bounds(&entry["levels"], *level))
            } else {
                enchantments.iter().any(|(id, _)| {
                    let level = enchantments
                        .iter()
                        .find(|(name, _)| name == id)
                        .map_or(0, |(_, level)| *level);
                    level != 0
                        && in_set("enchantment", &entry["enchantments"], id, contains_tag)
                        && int_bounds(&entry["levels"], level)
                })
            }
        })
}

fn in_set(
    registry: &str,
    set: &Value,
    id: &str,
    contains_tag: &dyn Fn(&str, &str, &str) -> bool,
) -> bool {
    match set {
        Value::String(value) => value
            .strip_prefix('#')
            .map_or(value == id, |tag| contains_tag(registry, tag, id)),
        Value::Array(values) => values
            .iter()
            .filter_map(Value::as_str)
            .any(|value| value == id),
        _ => false,
    }
}

/// `ContainerPredicate`, a `SingleComponentItemPredicate`: a stack without the
/// `minecraft:container` component fails. Its `items` is a `CollectionPredicate` over the
/// container's non-empty stacks: every `contains` test holds for some stack
/// (`CollectionContentsPredicate`), each `count` test holds for a number of stacks in its
/// bounds (`CollectionCountsPredicate`), and the stack count is in `size`.
fn container_matches(
    items: &Value,
    stack: &dyn LootStackAccess,
    template: Template<'_>,
    contains_tag: &dyn Fn(&str, &str, &str) -> bool,
) -> bool {
    let Some(Some(Tag::List(entries))) = stack
        .components()
        .iter()
        .rev()
        .find(|(id, _)| id == "minecraft:container")
        .map(|(_, value)| value.as_ref())
    else {
        return false;
    };
    let stacks: Vec<ComponentStack> = entries
        .iter()
        .filter_map(|entry| contained_stack(entry.get("item")?))
        .collect();
    let test = |predicate: &Value, stack: &ComponentStack| {
        stored_matches(predicate, stack, template, contains_tag)
    };
    let contains = items["contains"]
        .as_array()
        .into_iter()
        .flatten()
        .all(|p| stacks.iter().any(|stack| test(p, stack)));
    let counts = items["count"]
        .as_array()
        .into_iter()
        .flatten()
        .all(|entry| {
            let n = stacks
                .iter()
                .filter(|stack| test(&entry["test"], stack))
                .count();
            int_bounds(&entry["count"], n as i32)
        });
    contains && counts && int_bounds(&items["size"], stacks.len() as i32)
}

/// A stack saved in a container component (`ItemStack.CODEC`: `id`, `count` defaulting to
/// 1, `components`), as the evaluator reads it. Air and empty stacks are left out.
fn contained_stack(item: &Tag) -> Option<ComponentStack> {
    let Some(Tag::String(id)) = item.get("id") else {
        return None;
    };
    let count = match item.get("count") {
        None => 1,
        Some(Tag::Int(n)) => *n,
        Some(Tag::Byte(n)) => i32::from(*n),
        Some(Tag::Short(n)) => i32::from(*n),
        Some(_) => return None,
    };
    let empty = Compound::new();
    let components = match item.get("components") {
        Some(Tag::Compound(components)) => components,
        _ => &empty,
    };
    let stack = ComponentStack::new(&id.to_string_lossy(), count, components);
    (!super::pool::stack_is_empty(&stack)).then_some(stack)
}

/// The levels of a `minecraft:enchantments` component (`ItemEnchantments.CODEC`: enchantment
/// to level).
pub fn enchantment_levels(component: Option<&Tag>) -> Vec<(String, i32)> {
    let Some(Tag::Compound(levels)) = component else {
        return Vec::new();
    };
    levels
        .iter()
        .filter_map(|(id, level)| {
            let level = match level {
                Tag::Byte(level) => i32::from(*level),
                Tag::Short(level) => i32::from(*level),
                Tag::Int(level) => *level,
                _ => return None,
            };
            Some((id.to_string_lossy(), level))
        })
        .collect()
}
