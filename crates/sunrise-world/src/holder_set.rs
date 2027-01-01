//! Holder sets as data files write them, read by one decoder for every field
//! vanilla types as a `HolderSet`: an id, a `#tag`, a list of ids
//! (`HolderSetCodec`), NeoForge's `neoforge:any`, `neoforge:and` /
//! `neoforge:or` (`values`) and `neoforge:not` (`value`) objects
//! (`AnyHolderSet`, `AndHolderSet`, `OrHolderSet`, `NotHolderSet`), and
//! mod-registered kinds in `neoforge:holder_set_type` (`HolderSetType`),
//! nested freely.
use mod_api::{
    __private::RegisteredHolderSetKind, DatapackValue, HolderSetError, HolderSetLookup, Identifier,
};
use serde_json::{Map, Number, Value};
use std::{borrow::Cow, cell::OnceCell, collections::BTreeSet};

/// Load-scoped table of registered custom holder set kinds (`neoforge:holder_set_type`).
///
/// Production loaders borrow [`HolderSetKinds::installed`] without cloning; unit tests can build
/// an isolated table with [`HolderSetKinds::from_slice`] without mutating process-global state.
#[derive(Clone, Default)]
pub struct HolderSetKinds {
    kinds: Cow<'static, [RegisteredHolderSetKind]>,
}

impl HolderSetKinds {
    /// Empty table (only vanilla forms and the four built-in `neoforge:*` kinds are accepted).
    pub fn empty() -> Self {
        Self {
            kinds: Cow::Borrowed(&[]),
        }
    }

    /// Borrow the current installed mod epoch's registered holder set kinds without cloning.
    pub fn installed() -> Self {
        Self {
            kinds: Cow::Borrowed(mod_api::__private::installed_holder_set_types()),
        }
    }

    /// Build a load-scoped table from an explicit slice of registered kinds.
    pub fn from_slice(kinds: &[RegisteredHolderSetKind]) -> Self {
        Self {
            kinds: Cow::Owned(kinds.to_vec()),
        }
    }

    /// Look up a registered custom kind by its canonical namespaced ID.
    pub fn get(&self, id: &str) -> Option<&RegisteredHolderSetKind> {
        self.kinds.iter().find(|kind| kind.id.as_str() == id)
    }

    /// Whether no mod-registered kinds are present.
    pub fn is_empty(&self) -> bool {
        self.kinds.is_empty()
    }
}

/// One registry, as a reader binds it: what an id and a tag resolve to.
pub trait HolderLookup<E = String> {
    type Id: Ord + Clone;
    /// The registry's entry noun in errors (`biome`, `block`, `item`...).
    fn what(&self) -> &str;
    /// The members one entry id stands for (a block stands for all its states).
    fn entry(&self, id: &str) -> Result<Vec<Self::Id>, E>;
    /// A tag's members; `tag` has no `#`.
    fn tag(&self, tag: &str) -> Result<Vec<Self::Id>, E>;
    /// Every entry: what `any` holds and what `not` takes its value from.
    fn all(&self) -> Result<Vec<Self::Id>, E>;

    /// Canonical namespaced registry key (e.g. `"minecraft:block"`, `"minecraft:worldgen/biome"`).
    /// When `None`, custom holder-set lookups qualify [`Self::what`] with `minecraft:`.
    fn registry_key(&self) -> Option<&str> {
        None
    }

    /// Every entry's canonical identifier in registry order, for custom holder-set kinds.
    /// Returns `None` when the key universe is unavailable at this load site.
    fn entry_keys(&self) -> Option<Result<Vec<String>, E>> {
        None
    }

    /// Whether `id` exists in this registry.
    fn contains_key(&self, id: &str) -> bool {
        self.entry(id).is_ok()
    }

    /// Bound member identifiers of `#tag` (without `#`) for custom holder-set kinds.
    ///
    /// Returns `Some(Ok(members))` when `#tag` is defined (including `Some(Ok(vec![]))` for a
    /// defined empty tag), `Some(Err(err))` on tag error, and `None` when `#tag` is missing
    /// (reported as `Missing tag: '...' in '...'`, matching `HolderSetCodec.lookupTag`).
    fn defined_tag_keys(&self, _tag: &str) -> Option<Result<Vec<String>, E>> {
        None
    }
}

/// The members `value` names in `lookup`'s registry, in holder-set order
/// without repeats: `or` concatenates its values, `and` keeps its first
/// value's order, `any` and `not` follow `all`, and custom kinds preserve their
/// returned iteration order. Lookup failures keep their error type.
pub fn resolve<L: HolderLookup<E> + ?Sized, E: From<String>>(
    value: &Value,
    lookup: &L,
) -> Result<Vec<L::Id>, E> {
    let kinds = HolderSetKinds::installed();
    resolve_with_kinds(value, lookup, &kinds)
}

/// Like [`resolve`], using an explicit load-scoped [`HolderSetKinds`] table.
pub fn resolve_with_kinds<L: HolderLookup<E> + ?Sized, E: From<String>>(
    value: &Value,
    lookup: &L,
    kinds: &HolderSetKinds,
) -> Result<Vec<L::Id>, E> {
    decode_iterative(value, lookup, kinds, false, None, &[])
}

/// `HolderSetCodec.directCodec` with the registry element's inline codec.
/// Vanilla direct lists keep holder order and multiplicity; NeoForge's
/// composite sets still use the shared set operations.
pub(crate) fn resolve_with_inline<L: HolderLookup<E>, E: From<String>>(
    value: &Value,
    lookup: &L,
    always_list: bool,
    inline: &dyn Fn(&Value) -> Result<L::Id, E>,
) -> Result<Vec<L::Id>, E> {
    let kinds = HolderSetKinds::installed();
    decode_iterative(value, lookup, &kinds, always_list, Some(inline), &[])
}

type InlineHolder<'a, Id, E> = &'a dyn Fn(&Value) -> Result<Id, E>;

enum Frame<'v> {
    Eval(&'v Value),
    CombineOr { count: usize },
    CombineAnd { count: usize },
    ApplyNot,
}

fn decode_iterative<L: HolderLookup<E> + ?Sized, E: From<String>>(
    root: &Value,
    lookup: &L,
    kinds: &HolderSetKinds,
    always_list: bool,
    inline: Option<InlineHolder<'_, L::Id, E>>,
    active: &[(Identifier, DatapackValue)],
) -> Result<Vec<L::Id>, E> {
    let element = |value: &Value| match value {
        Value::String(name) if !name.starts_with('#') => lookup.entry(name),
        Value::Object(_) => {
            inline.ok_or_else(|| format!("not a {} holder", lookup.what()))?(value).map(|v| vec![v])
        }
        _ => Err(format!("not a {} holder", lookup.what()).into()),
    };

    let mut work = vec![Frame::Eval(root)];
    let mut results: Vec<Vec<L::Id>> = Vec::new();

    while let Some(frame) = work.pop() {
        match frame {
            Frame::Eval(value) => match value {
                Value::String(name) if name.starts_with('#') => {
                    results.push(unique(lookup.tag(&name[1..])?));
                }
                Value::Array(list) => {
                    let mut out = Vec::new();
                    for v in list {
                        out.extend(element(v)?);
                    }
                    results.push(if inline.is_some() { out } else { unique(out) });
                }
                Value::Object(object) => {
                    let kind = object.get("type").and_then(Value::as_str).unwrap_or("");
                    match kind.strip_prefix("neoforge:").unwrap_or(kind) {
                        "any" => results.push(unique(lookup.all()?)),
                        short @ ("or" | "and") => {
                            let values =
                                object.get("values").and_then(Value::as_array).ok_or_else(
                                    || format!("{} holder set {kind}: no values", lookup.what()),
                                )?;
                            work.push(if short == "or" {
                                Frame::CombineOr {
                                    count: values.len(),
                                }
                            } else {
                                Frame::CombineAnd {
                                    count: values.len(),
                                }
                            });
                            for child in values.iter().rev() {
                                work.push(Frame::Eval(child));
                            }
                        }
                        "not" => {
                            let inner = object.get("value").ok_or_else(|| {
                                format!("{} holder set {kind}: no value", lookup.what())
                            })?;
                            work.push(Frame::ApplyNot);
                            work.push(Frame::Eval(inner));
                        }
                        _ => {
                            if let Some(registered) = kinds.get(kind) {
                                results.push(resolve_custom_kind(
                                    registered, object, lookup, kinds, active,
                                )?);
                            } else if !always_list && inline.is_some() {
                                results.push(element(value)?);
                            } else {
                                return Err(format!(
                                    "{} set type {kind:?} is not read",
                                    lookup.what()
                                )
                                .into());
                            }
                        }
                    }
                }
                _ if !always_list => {
                    let out = element(value)?;
                    results.push(if inline.is_some() { out } else { unique(out) });
                }
                _ => {
                    return Err(format!(
                        "{} holder set must be a list, tag or custom set",
                        lookup.what()
                    )
                    .into());
                }
            },
            Frame::CombineOr { count } => {
                let start = results.len() - count;
                let mut out = Vec::new();
                for set in results.drain(start..) {
                    out.extend(set);
                }
                results.push(unique(out));
            }
            Frame::CombineAnd { count } => {
                let start = results.len() - count;
                let mut iter = results.drain(start..);
                let mut out = iter.next().map(unique).unwrap_or_default();
                for set in iter {
                    // ORDER-FREE: membership only
                    let set: BTreeSet<_> = set.into_iter().collect(); // LOOKUP
                    out.retain(|id| set.contains(id));
                }
                results.push(out);
            }
            Frame::ApplyNot => {
                let inner: BTreeSet<_> = results.pop().unwrap_or_default().into_iter().collect(); // LOOKUP
                let complement = unique(lookup.all()?)
                    .into_iter()
                    .filter(|id| !inner.contains(id))
                    .collect();
                results.push(complement);
            }
        }
    }

    Ok(results.pop().unwrap_or_default())
}

fn canonical_registry_id<L: HolderLookup<E> + ?Sized, E>(lookup: &L) -> Identifier {
    if let Some(key) = lookup.registry_key()
        && let Some(parsed) = Identifier::parse_namespaced(key)
    {
        return parsed;
    }
    let what = lookup.what();
    let candidate = if what.contains(':') {
        what.to_owned()
    } else {
        format!("minecraft:{}", what.replace(' ', "_"))
    };
    Identifier::parse_namespaced(&candidate)
        .unwrap_or_else(|| Identifier::parse_namespaced("minecraft:unknown").unwrap())
}

fn qualify_id(raw: &str) -> String {
    if raw.contains(':') {
        raw.to_owned()
    } else {
        format!("minecraft:{raw}")
    }
}

/// Convert a JSON object's fields (excluding `"type"`) into a [`DatapackValue::Map`].
pub fn json_object_to_datapack_map(object: &Map<String, Value>) -> DatapackValue {
    DatapackValue::Map(
        object
            .iter()
            .filter(|(k, _)| k.as_str() != "type")
            .map(|(k, v)| (k.clone(), json_to_datapack_value(v)))
            .collect(),
    )
}

/// Convert arbitrary JSON data into a mod-API [`DatapackValue`].
pub fn json_to_datapack_value(value: &Value) -> DatapackValue {
    match value {
        Value::Null => DatapackValue::Absent,
        Value::Bool(b) => DatapackValue::Bool(*b),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                DatapackValue::Int(i)
            } else {
                DatapackValue::Float(n.as_f64().unwrap_or(0.0))
            }
        }
        Value::String(s) => DatapackValue::Text(s.clone()),
        Value::Array(items) => {
            DatapackValue::List(items.iter().map(json_to_datapack_value).collect())
        }
        Value::Object(map) => DatapackValue::Map(
            map.iter()
                .map(|(k, v)| (k.clone(), json_to_datapack_value(v)))
                .collect(),
        ),
    }
}

/// Convert a mod-API [`DatapackValue`] back into JSON data for nested holder-set decoding.
pub fn datapack_value_to_json(value: &DatapackValue) -> Result<Value, HolderSetError> {
    match value {
        DatapackValue::Absent => Ok(Value::Null),
        DatapackValue::Bool(b) => Ok(Value::Bool(*b)),
        DatapackValue::Int(i) => Ok(Value::Number(Number::from(*i))),
        DatapackValue::Float(f) => Number::from_f64(*f)
            .map(Value::Number)
            .ok_or_else(|| HolderSetError::new("non-finite float in nested holder set")),
        DatapackValue::Text(s) => Ok(Value::String(s.clone())),
        DatapackValue::List(items) => items
            .iter()
            .map(datapack_value_to_json)
            .collect::<Result<Vec<_>, _>>()
            .map(Value::Array),
        DatapackValue::Map(pairs) | DatapackValue::Record(pairs) => {
            let mut map = Map::with_capacity(pairs.len());
            for (k, v) in pairs {
                map.insert(k.clone(), datapack_value_to_json(v)?);
            }
            Ok(Value::Object(map))
        }
        DatapackValue::Variant { id, fields } => {
            let mut map = Map::with_capacity(fields.len() + 1);
            map.insert("type".to_owned(), Value::String(id.clone()));
            for (k, v) in fields {
                map.insert(k.clone(), datapack_value_to_json(v)?);
            }
            Ok(Value::Object(map))
        }
        other => Err(HolderSetError::new(format!(
            "unsupported nested holder set value: {other:?}"
        ))),
    }
}

fn resolve_custom_kind<L: HolderLookup<E> + ?Sized, E: From<String>>(
    registered: &RegisteredHolderSetKind,
    object: &Map<String, Value>,
    lookup: &L,
    kinds: &HolderSetKinds,
    active: &[(Identifier, DatapackValue)],
) -> Result<Vec<L::Id>, E> {
    let registry = canonical_registry_id(lookup);
    // Erase through `&dyn HolderLookup<String, Id = String>` once so nested custom kinds
    // do not instantiate recursive generic layers, and cache the qualified key set once
    // per resolve so entry validation is O(log N) per returned id.
    let adapter = ErasedKeyAdapter {
        inner: lookup,
        registry: registry.clone(),
        known_keys: OnceCell::new(),
        _err: std::marker::PhantomData,
    };
    let resolved_ids =
        resolve_custom_kind_ids(registered, object, registry, &adapter, kinds, active)
            .map_err(E::from)?;
    materialize_resolved_ids(registered, resolved_ids, lookup, &adapter)
}

fn resolve_custom_kind_ids(
    registered: &RegisteredHolderSetKind,
    object: &Map<String, Value>,
    registry: Identifier,
    lookup: &dyn HolderLookup<String, Id = String>,
    kinds: &HolderSetKinds,
    active: &[(Identifier, DatapackValue)],
) -> Result<Vec<Identifier>, String> {
    let data = json_object_to_datapack_map(object);
    if active
        .iter()
        .any(|(id, prev_data)| id == &registered.id && prev_data == &data)
    {
        return Err(format!(
            "{} holder set {}: cyclic nested holder set",
            lookup.what(),
            registered.id
        ));
    }
    let mut next_active = Vec::with_capacity(active.len() + 1);
    next_active.extend_from_slice(active);
    next_active.push((registered.id.clone(), data.clone()));
    let bridge = ErasedBridgeLookup {
        registry,
        lookup,
        kinds,
        active: &next_active,
    };
    registered
        .resolve_data(&data, &bridge)
        .map_err(|error| format!("{} holder set {}: {error}", lookup.what(), registered.id))
}

fn materialize_resolved_ids<L: HolderLookup<E> + ?Sized, E: From<String>>(
    registered: &RegisteredHolderSetKind,
    resolved_ids: Vec<Identifier>,
    lookup: &L,
    key_check: &dyn HolderLookup<String, Id = String>,
) -> Result<Vec<L::Id>, E> {
    let mut seen_keys = BTreeSet::new(); // LOOKUP
    let mut out = Vec::new();
    for id in resolved_ids {
        if !seen_keys.insert(id.clone()) {
            continue;
        }
        if !key_check.contains_key(id.as_str()) {
            return Err(format!(
                "{} holder set {}: unknown entry {id}",
                lookup.what(),
                registered.id
            )
            .into());
        }
        out.extend(lookup.entry(id.as_str())?);
    }
    Ok(unique(out))
}

struct ErasedBridgeLookup<'a> {
    registry: Identifier,
    lookup: &'a dyn HolderLookup<String, Id = String>,
    kinds: &'a HolderSetKinds,
    active: &'a [(Identifier, DatapackValue)],
}

impl HolderSetLookup for ErasedBridgeLookup<'_> {
    fn registry(&self) -> &Identifier {
        &self.registry
    }

    fn entries(&self) -> Result<Vec<Identifier>, HolderSetError> {
        let keys = match self.lookup.entry_keys() {
            Some(Ok(keys)) => keys,
            Some(Err(_)) => {
                return Err(HolderSetError::new(format!(
                    "{} universe lookup failed",
                    self.lookup.what()
                )));
            }
            None => {
                return Err(HolderSetError::new(format!(
                    "{} universe is unavailable",
                    self.lookup.what()
                )));
            }
        };
        keys.into_iter()
            .map(|key| {
                Identifier::parse_namespaced(&qualify_id(&key)).ok_or_else(|| {
                    HolderSetError::new(format!("invalid registry entry id {key:?}"))
                })
            })
            .collect()
    }

    fn contains_entry(&self, id: &Identifier) -> bool {
        self.lookup.contains_key(id.as_str())
    }

    fn tag(&self, tag: &Identifier) -> Result<Vec<Identifier>, HolderSetError> {
        let members = match self.lookup.defined_tag_keys(tag.as_str()) {
            Some(Ok(members)) => members,
            Some(Err(_)) => {
                return Err(HolderSetError::new(format!(
                    "failed to read tag '{tag}' in '{}'",
                    self.registry
                )));
            }
            None => {
                return Err(HolderSetError::new(format!(
                    "Missing tag: '{tag}' in '{}'",
                    self.registry
                )));
            }
        };
        members
            .into_iter()
            .map(|member| {
                Identifier::parse_namespaced(&qualify_id(&member))
                    .ok_or_else(|| HolderSetError::new(format!("invalid tag member {member:?}")))
            })
            .collect()
    }

    fn resolve_nested(&self, value: &DatapackValue) -> Result<Vec<Identifier>, HolderSetError> {
        let json = datapack_value_to_json(value)?;
        let keys = decode_iterative(&json, self.lookup, self.kinds, false, None, self.active)
            .map_err(HolderSetError::new)?;
        keys.into_iter()
            .map(|key| {
                Identifier::parse_namespaced(&qualify_id(&key))
                    .ok_or_else(|| HolderSetError::new(format!("invalid nested entry id {key:?}")))
            })
            .collect()
    }
}

struct ErasedKeyAdapter<'a, L: HolderLookup<E> + ?Sized, E> {
    inner: &'a L,
    registry: Identifier,
    known_keys: OnceCell<Option<BTreeSet<String>>>, // LOOKUP
    _err: std::marker::PhantomData<fn() -> E>,
}

impl<L: HolderLookup<E> + ?Sized, E: From<String>> ErasedKeyAdapter<'_, L, E> {
    fn known_keys(&self) -> Option<&BTreeSet<String>> {
        self.known_keys
            .get_or_init(|| {
                self.inner.entry_keys().and_then(|res| {
                    res.ok()
                        .map(|keys| keys.iter().map(|k| qualify_id(k)).collect())
                })
            })
            .as_ref()
    }
}

impl<L: HolderLookup<E> + ?Sized, E: From<String>> HolderLookup<String>
    for ErasedKeyAdapter<'_, L, E>
{
    type Id = String;

    fn what(&self) -> &str {
        self.inner.what()
    }

    fn registry_key(&self) -> Option<&str> {
        Some(self.registry.as_str())
    }

    fn entry(&self, id: &str) -> Result<Vec<String>, String> {
        let canonical = qualify_id(id);
        if self.contains_key(&canonical) {
            Ok(vec![canonical])
        } else {
            Err(format!("unknown {} {canonical}", self.inner.what()))
        }
    }

    fn tag(&self, tag: &str) -> Result<Vec<String>, String> {
        let canonical = qualify_id(tag);
        match self.inner.defined_tag_keys(&canonical) {
            Some(Ok(members)) => Ok(members),
            Some(Err(_)) => Err(format!(
                "failed to read tag '{canonical}' in '{}'",
                self.registry
            )),
            None => Err(format!("Missing tag: '{canonical}' in '{}'", self.registry)),
        }
    }

    fn all(&self) -> Result<Vec<String>, String> {
        match self.inner.entry_keys() {
            Some(Ok(keys)) => Ok(keys),
            Some(Err(_)) => Err(format!("{} universe lookup failed", self.inner.what())),
            None => Err(format!("{} universe is unavailable", self.inner.what())),
        }
    }

    fn entry_keys(&self) -> Option<Result<Vec<String>, String>> {
        self.inner
            .entry_keys()
            .map(|res| res.map_err(|_| format!("{} universe lookup failed", self.inner.what())))
    }

    fn contains_key(&self, id: &str) -> bool {
        if let Some(known) = self.known_keys() {
            return known.contains(&qualify_id(id));
        }
        self.inner.contains_key(id)
    }

    fn defined_tag_keys(&self, tag: &str) -> Option<Result<Vec<String>, String>> {
        self.inner.defined_tag_keys(tag).map(|res| {
            res.map_err(|_| format!("failed to read tag '{tag}' in '{}'", self.registry))
        })
    }
}

/// `ids` in order, each first occurrence kept.
fn unique<T: Ord + Clone>(ids: Vec<T>) -> Vec<T> {
    let mut seen = BTreeSet::new(); // LOOKUP
    ids.into_iter()
        .filter(|id| seen.insert(id.clone()))
        .collect()
}

/// The ids a holder set names in a registry of string ids: the shape loot,
/// enchantment and biome-modifier readers keep.
pub struct StringLookup<'a> {
    pub what: &'a str,
    /// The registry's ids; `None` when the reader can't list them, so `any`
    /// and `not` fail with an error naming the registry.
    pub ids: Option<&'a dyn Fn() -> Vec<String>>,
    pub tag: &'a dyn Fn(&str) -> Result<Vec<String>, String>,
    /// What one id stands for: itself, or an error for an id the reader refuses.
    pub entry: &'a dyn Fn(&str) -> Result<Vec<String>, String>,
    /// Optional bound-tag lookup distinguishing defined empty tags (`Some(Ok([]))`)
    /// from missing tags (`None`) for custom holder-set kinds.
    pub defined_tag: Option<&'a dyn Fn(&str) -> Option<Result<Vec<String>, String>>>,
}

impl HolderLookup for StringLookup<'_> {
    type Id = String;
    fn what(&self) -> &str {
        self.what
    }
    fn entry(&self, id: &str) -> Result<Vec<String>, String> {
        (self.entry)(id)
    }
    fn tag(&self, tag: &str) -> Result<Vec<String>, String> {
        (self.tag)(tag)
    }
    fn all(&self) -> Result<Vec<String>, String> {
        self.ids
            .map(|ids| ids())
            .ok_or_else(|| format!("{} universe is unavailable", self.what))
    }
    fn entry_keys(&self) -> Option<Result<Vec<String>, String>> {
        self.ids.map(|ids| Ok(ids()))
    }
    fn contains_key(&self, id: &str) -> bool {
        if let Some(ids) = self.ids {
            let target = qualify_id(id);
            return ids().iter().any(|existing| qualify_id(existing) == target);
        }
        (self.entry)(id).is_ok()
    }
    fn defined_tag_keys(&self, tag: &str) -> Option<Result<Vec<String>, String>> {
        if let Some(defined_tag) = self.defined_tag {
            return defined_tag(tag);
        }
        Some((self.tag)(tag))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mod_api::{HolderSetKind, Wire};
    use serde_json::json;
    use std::sync::Arc;

    struct Biomes;
    impl HolderLookup for Biomes {
        type Id = &'static str;
        fn what(&self) -> &str {
            "biome"
        }
        fn registry_key(&self) -> Option<&str> {
            Some("minecraft:worldgen/biome")
        }
        fn entry(&self, id: &str) -> Result<Vec<&'static str>, String> {
            ["minecraft:plains", "minecraft:ocean", "minecraft:desert"]
                .into_iter()
                .find(|b| *b == id)
                .map(|b| vec![b])
                .ok_or_else(|| format!("unknown biome {id}"))
        }
        fn tag(&self, tag: &str) -> Result<Vec<&'static str>, String> {
            match tag {
                "minecraft:is_ocean" => Ok(vec!["minecraft:ocean"]),
                "minecraft:is_dry" => Ok(vec!["minecraft:desert"]),
                "minecraft:empty_tag" => Ok(vec![]),
                _ => Err(format!("unknown biome tag {tag}")),
            }
        }
        fn all(&self) -> Result<Vec<&'static str>, String> {
            Ok(vec![
                "minecraft:plains",
                "minecraft:ocean",
                "minecraft:desert",
            ])
        }
        fn entry_keys(&self) -> Option<Result<Vec<String>, String>> {
            Some(Ok(vec![
                "minecraft:plains".into(),
                "minecraft:ocean".into(),
                "minecraft:desert".into(),
            ]))
        }
        fn defined_tag_keys(&self, tag: &str) -> Option<Result<Vec<String>, String>> {
            match tag {
                "minecraft:is_ocean" => Some(Ok(vec!["minecraft:ocean".into()])),
                "minecraft:is_dry" => Some(Ok(vec!["minecraft:desert".into()])),
                "minecraft:empty_tag" => Some(Ok(vec![])),
                _ => None,
            }
        }
    }

    fn set(value: Value) -> Result<Vec<&'static str>, String> {
        resolve_with_kinds(&value, &Biomes, &HolderSetKinds::empty())
    }

    #[test]
    fn unavailable_universes_and_missing_object_fields_name_the_registry() {
        let lookup = StringLookup {
            what: "instrument",
            ids: None,
            tag: &|_| Ok(Vec::new()),
            entry: &|id| Ok(vec![id.to_owned()]),
            defined_tag: None,
        };
        for value in [
            json!({"type":"neoforge:any"}),
            json!({"type":"neoforge:not", "value":[]}),
        ] {
            let error = resolve_with_kinds(&value, &lookup, &HolderSetKinds::empty()).unwrap_err();
            assert!(
                error.contains("instrument") && error.contains("unavailable"),
                "{error}"
            );
        }
        for kind in ["neoforge:and", "neoforge:or", "neoforge:not"] {
            let error =
                resolve_with_kinds(&json!({"type":kind}), &lookup, &HolderSetKinds::empty())
                    .unwrap_err();
            assert!(
                error.contains("instrument") && error.contains(kind),
                "{error}"
            );
        }
    }

    #[test]
    fn plain_forms_resolve_as_vanilla_reads_them() {
        assert_eq!(set(json!("minecraft:plains")), Ok(vec!["minecraft:plains"]));
        assert_eq!(
            set(json!("#minecraft:is_ocean")),
            Ok(vec!["minecraft:ocean"])
        );
        assert_eq!(
            set(json!([
                "minecraft:plains",
                "minecraft:desert",
                "minecraft:plains"
            ])),
            Ok(vec!["minecraft:plains", "minecraft:desert"])
        );
        assert!(set(json!(["#minecraft:is_ocean"])).is_err());
        assert!(set(json!(3)).is_err());
    }

    #[test]
    fn neoforge_objects_nest_iteratively_without_depth_cap() {
        assert_eq!(
            set(json!({"type": "neoforge:not", "value": "#minecraft:is_ocean"})),
            Ok(vec!["minecraft:plains", "minecraft:desert"])
        );
        assert_eq!(
            set(json!({"type": "neoforge:and", "values": [
                {"type": "neoforge:any"},
                {"type": "neoforge:not", "value": {"type": "neoforge:or", "values": [
                    "#minecraft:is_ocean", "minecraft:plains"]}}
            ]})),
            Ok(vec!["minecraft:desert"])
        );
        // Nest 80 levels deep (> 64): iterative evaluation succeeds without an arbitrary cap.
        let mut deep = json!("minecraft:desert");
        for _ in 0..80 {
            deep = json!({"type": "neoforge:or", "values": [deep]});
        }
        assert_eq!(set(deep), Ok(vec!["minecraft:desert"]));
        assert_eq!(set(json!({"type": "neoforge:any"})).unwrap().len(), 3);
        assert!(set(json!({"type": "neoforge:or"})).is_err());
        assert!(set(json!({"type": "example:custom"})).is_err());
    }

    #[derive(Clone, Debug, PartialEq, Wire)]
    struct TagWithoutConfig {
        tag: Identifier,
        without: DatapackValue,
    }

    struct TagWithoutKind;
    impl HolderSetKind for TagWithoutKind {
        type Config = TagWithoutConfig;

        fn decode(&self, data: &DatapackValue) -> Result<Self::Config, HolderSetError> {
            let tag_str = data
                .get("tag")
                .and_then(DatapackValue::as_text)
                .ok_or_else(|| HolderSetError::field("tag", "expected tag string"))?;
            let tag = Identifier::parse_namespaced(tag_str.trim_start_matches('#'))
                .ok_or_else(|| HolderSetError::field("tag", format!("invalid tag {tag_str:?}")))?;
            let without = data
                .get("without")
                .cloned()
                .ok_or_else(|| HolderSetError::field("without", "missing nested operand"))?;
            Ok(TagWithoutConfig { tag, without })
        }

        fn resolve(
            &self,
            config: &Self::Config,
            lookup: &dyn HolderSetLookup,
        ) -> Result<Vec<Identifier>, HolderSetError> {
            let members = lookup.tag(&config.tag)?;
            let excluded: BTreeSet<Identifier> = lookup
                .resolve_nested(&config.without)?
                .into_iter()
                .collect();
            Ok(members
                .into_iter()
                .filter(|id| !excluded.contains(id))
                .collect())
        }
    }

    struct ReverseAllKind;
    impl HolderSetKind for ReverseAllKind {
        type Config = ();
        fn decode(&self, _: &DatapackValue) -> Result<(), HolderSetError> {
            Ok(())
        }
        fn resolve(
            &self,
            _: &(),
            lookup: &dyn HolderSetLookup,
        ) -> Result<Vec<Identifier>, HolderSetError> {
            let mut entries = lookup.entries()?;
            entries.reverse();
            Ok(entries)
        }
    }

    fn custom_kinds() -> HolderSetKinds {
        struct Erased<K>(K);
        impl<K: HolderSetKind> mod_api::__private::ErasedHolderSetKind for Erased<K> {
            fn resolve_data(
                &self,
                data: &DatapackValue,
                lookup: &dyn HolderSetLookup,
            ) -> Result<Vec<Identifier>, HolderSetError> {
                let cfg = self.0.decode(data)?;
                self.0.resolve(&cfg, lookup)
            }
        }
        let owner = mod_api::__private::game::CallbackOwner::for_mod("hs_provider");
        HolderSetKinds::from_slice(&[
            RegisteredHolderSetKind::new(
                Identifier::parse_namespaced("hs_provider:tag_without").unwrap(),
                "hs_provider",
                owner.clone(),
                Arc::new(Erased(TagWithoutKind)),
            ),
            RegisteredHolderSetKind::new(
                Identifier::parse_namespaced("hs_provider:reverse_all").unwrap(),
                "hs_provider",
                owner,
                Arc::new(Erased(ReverseAllKind)),
            ),
        ])
    }

    #[test]
    fn custom_kind_distinguishes_missing_tag_from_defined_empty_tag_and_preserves_order() {
        let kinds = custom_kinds();
        // Defined empty tag succeeds with empty set.
        let empty = resolve_with_kinds(
            &json!({
                "type": "hs_provider:tag_without",
                "tag": "#minecraft:empty_tag",
                "without": []
            }),
            &Biomes,
            &kinds,
        )
        .unwrap();
        assert!(empty.is_empty());

        // Missing tag fails with "Missing tag".
        let missing = resolve_with_kinds(
            &json!({
                "type": "hs_provider:tag_without",
                "tag": "#minecraft:does_not_exist",
                "without": []
            }),
            &Biomes,
            &kinds,
        )
        .unwrap_err();
        assert!(missing.contains("Missing tag"), "{missing}");

        // Observable iteration order is preserved (not resorted into registry order).
        let reversed =
            resolve_with_kinds(&json!({"type": "hs_provider:reverse_all"}), &Biomes, &kinds)
                .unwrap();
        assert_eq!(
            reversed,
            vec!["minecraft:desert", "minecraft:ocean", "minecraft:plains"]
        );

        // Nesting a custom kind inside a custom kind's `resolve_nested` works without
        // generic recursion.
        let nested = resolve_with_kinds(
            &json!({
                "type": "hs_provider:tag_without",
                "tag": "#minecraft:is_ocean",
                "without": {
                    "type": "hs_provider:tag_without",
                    "tag": "#minecraft:is_ocean",
                    "without": []
                }
            }),
            &Biomes,
            &kinds,
        )
        .unwrap();
        assert!(nested.is_empty());
    }

    #[test]
    fn custom_kind_failures_panics_cycles_and_key_caching() {
        struct Erased<K>(K);
        impl<K: HolderSetKind> mod_api::__private::ErasedHolderSetKind for Erased<K> {
            fn resolve_data(
                &self,
                data: &DatapackValue,
                lookup: &dyn HolderSetLookup,
            ) -> Result<Vec<Identifier>, HolderSetError> {
                let cfg = self.0.decode(data)?;
                self.0.resolve(&cfg, lookup)
            }
        }

        struct ErrKind;
        impl HolderSetKind for ErrKind {
            type Config = ();
            fn decode(&self, _: &DatapackValue) -> Result<(), HolderSetError> {
                Ok(())
            }
            fn resolve(
                &self,
                _: &(),
                _: &dyn HolderSetLookup,
            ) -> Result<Vec<Identifier>, HolderSetError> {
                Err(HolderSetError::new("explicit resolution refusal"))
            }
        }

        struct UnknownEntryKind;
        impl HolderSetKind for UnknownEntryKind {
            type Config = ();
            fn decode(&self, _: &DatapackValue) -> Result<(), HolderSetError> {
                Ok(())
            }
            fn resolve(
                &self,
                _: &(),
                _: &dyn HolderSetLookup,
            ) -> Result<Vec<Identifier>, HolderSetError> {
                Ok(vec![
                    Identifier::parse_namespaced("minecraft:not_a_biome").unwrap(),
                ])
            }
        }

        struct PanicKind(Arc<std::sync::atomic::AtomicUsize>);
        impl HolderSetKind for PanicKind {
            type Config = ();
            fn decode(&self, _: &DatapackValue) -> Result<(), HolderSetError> {
                Ok(())
            }
            fn resolve(
                &self,
                _: &(),
                _: &dyn HolderSetLookup,
            ) -> Result<Vec<Identifier>, HolderSetError> {
                self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                panic!("boom inside custom kind");
            }
        }

        struct CyclicKind;
        impl HolderSetKind for CyclicKind {
            type Config = DatapackValue;
            fn decode(&self, data: &DatapackValue) -> Result<DatapackValue, HolderSetError> {
                Ok(data.clone())
            }
            fn resolve(
                &self,
                cfg: &DatapackValue,
                lookup: &dyn HolderSetLookup,
            ) -> Result<Vec<Identifier>, HolderSetError> {
                let mut fields = match cfg {
                    DatapackValue::Map(pairs) => pairs.clone(),
                    _ => Vec::new(),
                };
                fields.push((
                    "type".to_owned(),
                    DatapackValue::Text("bad:cyclic".to_owned()),
                ));
                lookup.resolve_nested(&DatapackValue::Map(fields))
            }
        }

        let panic_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let ok_owner = mod_api::__private::game::CallbackOwner::for_mod("hs_provider");
        let bad_owner = mod_api::__private::game::CallbackOwner::for_mod("bad");
        let kinds = HolderSetKinds::from_slice(&[
            RegisteredHolderSetKind::new(
                Identifier::parse_namespaced("hs_provider:tag_without").unwrap(),
                "hs_provider",
                ok_owner.clone(),
                Arc::new(Erased(TagWithoutKind)),
            ),
            RegisteredHolderSetKind::new(
                Identifier::parse_namespaced("hs_provider:err").unwrap(),
                "hs_provider",
                ok_owner.clone(),
                Arc::new(Erased(ErrKind)),
            ),
            RegisteredHolderSetKind::new(
                Identifier::parse_namespaced("hs_provider:unknown_entry").unwrap(),
                "hs_provider",
                ok_owner,
                Arc::new(Erased(UnknownEntryKind)),
            ),
            RegisteredHolderSetKind::new(
                Identifier::parse_namespaced("bad:panic").unwrap(),
                "bad",
                bad_owner.clone(),
                Arc::new(Erased(PanicKind(Arc::clone(&panic_calls)))),
            ),
            RegisteredHolderSetKind::new(
                Identifier::parse_namespaced("bad:cyclic").unwrap(),
                "bad",
                bad_owner,
                Arc::new(Erased(CyclicKind)),
            ),
        ]);

        // 1. Unknown kind id.
        let err =
            resolve_with_kinds(&json!({"type": "other:missing"}), &Biomes, &kinds).unwrap_err();
        assert!(err.contains("other:missing"), "{err}");

        // 2. Field failing decode.
        let err = resolve_with_kinds(
            &json!({"type": "hs_provider:tag_without", "tag": 123, "without": []}),
            &Biomes,
            &kinds,
        )
        .unwrap_err();
        assert!(
            err.contains("hs_provider:tag_without") && err.contains("tag"),
            "{err}"
        );

        // 3. Kind returning Err from resolve.
        let err =
            resolve_with_kinds(&json!({"type": "hs_provider:err"}), &Biomes, &kinds).unwrap_err();
        assert!(
            err.contains("hs_provider:err") && err.contains("explicit resolution refusal"),
            "{err}"
        );

        // 4. Unknown entry id returned by resolve.
        let err = resolve_with_kinds(
            &json!({"type": "hs_provider:unknown_entry"}),
            &Biomes,
            &kinds,
        )
        .unwrap_err();
        assert!(
            err.contains("hs_provider:unknown_entry") && err.contains("minecraft:not_a_biome"),
            "{err}"
        );

        // 5. Cyclic kind resolving back to itself is refused without stack overflow.
        let err = resolve_with_kinds(&json!({"type": "bad:cyclic", "x": 1}), &Biomes, &kinds)
            .unwrap_err();
        assert!(
            err.contains("bad:cyclic") && err.contains("cyclic"),
            "{err}"
        );

        // 6. Kind panicking is caught and disables its owner so a second call does not re-enter.
        let err = resolve_with_kinds(&json!({"type": "bad:panic"}), &Biomes, &kinds).unwrap_err();
        assert!(err.contains("bad:panic"), "{err}");
        assert_eq!(panic_calls.load(std::sync::atomic::Ordering::SeqCst), 1);
        let err2 = resolve_with_kinds(&json!({"type": "bad:panic"}), &Biomes, &kinds).unwrap_err();
        assert!(err2.contains("bad:panic"), "{err2}");
        assert_eq!(panic_calls.load(std::sync::atomic::Ordering::SeqCst), 1);

        // 7. StringLookup universe closure is queried at most once when materializing many IDs.
        let id_calls = std::cell::Cell::new(0usize);
        let universe = || {
            id_calls.set(id_calls.get() + 1);
            vec![
                "minecraft:plains".into(),
                "minecraft:ocean".into(),
                "minecraft:desert".into(),
            ]
        };
        let lookup = StringLookup {
            what: "biome",
            ids: Some(&universe),
            tag: &|_| Ok(vec![]),
            entry: &|id| Ok(vec![id.to_owned()]),
            defined_tag: Some(&|_| Some(Ok(vec![]))),
        };
        let reverse_kinds = custom_kinds();
        let resolved = resolve_with_kinds(
            &json!({"type": "hs_provider:reverse_all"}),
            &lookup,
            &reverse_kinds,
        )
        .unwrap();
        assert_eq!(resolved.len(), 3);
        // 1 call for `lookup.entries()`, 1 call to populate `ErasedKeyAdapter::known_keys`
        // (constant, not proportional to the 3 returned IDs).
        assert_eq!(id_calls.get(), 2);
    }
}
