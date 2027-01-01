//! The `minecraft:block_transformer` registry (axe, hoe, shovel) that
//! `BlockTransformer.transformBlock` reads: each transform's `BlockStateProvider`
//! is decoded and evaluated through `sunrise_world::worldgen::state_provider`.
//! `tools/test_block_transformer_parity.py` compares every block state with
//! vanilla.
use crate::fast_hash::{FxHashMap, FxHashSet};
use crate::items::Items;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use sunrise_core::{
    identifier::Identifier,
    nbt::{Compound, Tag},
    random::{LegacyRandom, RandomSource},
};
use sunrise_world::{
    chunk::BlockState,
    heightmap::HeightmapType,
    registry::{BlockRegistry, BlockStateId},
    worldgen::{
        anchor::WorldGenerationContext,
        feature::FeatureWorld,
        placement::{PlacementContext, PlacementQueryError},
        state_provider::{BlockStateProvider, StateProviderBindings, StateProviderCatalog},
    },
};

/// One `BlockTransformData`.
#[derive(Clone)]
pub struct Transform {
    provider: BlockStateProvider,
    provider_tag: Tag,
    pub disallowed_faces: Vec<String>,
    pub sound: String,
    pub particle: String,
    pub loot: Option<String>,
    pub drop_strategy: String,
    pub update_from_neighbors: bool,
    pub transform_type: String,
    pub consume_on_use: bool,
    pub damage: u32,
}

/// Load-time O(1) hint for whether a transformer can act on a block, avoiding per-frame
/// provider/predicate/tag traversal during HUD draw.
#[derive(Clone, Default)]
enum GuideHint {
    #[default]
    Empty,
    Any,
    Specific(FxHashSet<String>), // LOOKUP
}

#[derive(Default)]
enum GuideHintBuilder {
    #[default]
    Empty,
    Any,
    Specific {
        blocks: FxHashSet<String>, // LOOKUP
        tags: FxHashSet<String>,   // LOOKUP
    },
}

fn tag_str(tag: &Tag) -> Option<String> {
    match tag {
        Tag::String(s) => s.to_string().ok(),
        _ => None,
    }
}

fn tag_ident(tag: &Tag) -> Option<String> {
    tag_str(tag).and_then(|s| Identifier::parse(&s).ok().map(|id| id.to_string()))
}

fn tag_is_zero_int(tag: &Tag) -> bool {
    matches!(
        tag,
        Tag::Byte(0) | Tag::Short(0) | Tag::Int(0) | Tag::Long(0)
    )
}

impl GuideHintBuilder {
    fn absorb_transform(&mut self, t: &Transform) {
        if matches!(self, Self::Any) {
            return;
        }
        self.absorb_provider(&t.provider_tag);
    }

    fn absorb_provider(&mut self, tag: &Tag) {
        if !matches!(tag, Tag::Compound(_)) {
            *self = Self::Any;
            return;
        }
        let kind = tag.get("type").and_then(tag_ident);
        if kind.as_deref() == Some("minecraft:rule_based") && tag.get("fallback").is_none() {
            let Some(Tag::List(rules)) = tag.get("rules") else {
                *self = Self::Any;
                return;
            };
            for rule in rules {
                if let Some(pred) = rule.get("if_true") {
                    self.absorb_predicate(pred);
                    if matches!(self, Self::Any) {
                        return;
                    }
                } else {
                    *self = Self::Any;
                    return;
                }
            }
            return;
        }
        *self = Self::Any;
    }

    fn is_zero_offset(tag: &Tag) -> bool {
        match tag.get("offset") {
            None => true,
            Some(Tag::List(arr)) if arr.len() == 3 => arr.iter().all(tag_is_zero_int),
            Some(Tag::IntArray(arr)) if arr.len() == 3 => arr.iter().all(|v| *v == 0),
            Some(_) => false,
        }
    }

    fn insert_block_or_tag(&mut self, raw: &str) {
        if matches!(self, Self::Any) {
            return;
        }
        if matches!(self, Self::Empty) {
            *self = Self::Specific {
                blocks: FxHashSet::default(),
                tags: FxHashSet::default(),
            };
        }
        let Self::Specific { blocks, tags } = self else {
            return;
        };
        if let Some(tag) = raw.strip_prefix('#') {
            if let Ok(canon) = Identifier::parse(tag) {
                tags.insert(canon.to_string());
            }
        } else if let Ok(canon) = Identifier::parse(raw) {
            blocks.insert(canon.to_string());
        }
    }

    fn absorb_predicate(&mut self, tag: &Tag) {
        if !matches!(tag, Tag::Compound(_)) {
            *self = Self::Any;
            return;
        }
        let kind = tag.get("type").and_then(tag_ident);
        match kind.as_deref() {
            Some("minecraft:matching_blocks") if Self::is_zero_offset(tag) => {
                match tag.get("blocks") {
                    Some(Tag::String(_)) => {
                        if let Some(s) = tag.get("blocks").and_then(tag_str) {
                            self.insert_block_or_tag(&s);
                        }
                    }
                    Some(Tag::List(arr)) => {
                        for entry in arr {
                            if let Some(s) = tag_str(entry) {
                                self.insert_block_or_tag(&s);
                            }
                        }
                    }
                    _ => *self = Self::Any,
                }
            }
            Some("minecraft:matching_block_tag") if Self::is_zero_offset(tag) => {
                if let Some(canon) = tag.get("tag").and_then(tag_ident) {
                    self.insert_block_or_tag(&format!("#{canon}"));
                } else {
                    *self = Self::Any;
                }
            }
            Some("minecraft:all_of") => {
                let Some(Tag::List(preds)) = tag.get("predicates") else {
                    *self = Self::Any;
                    return;
                };
                // Any single zero-offset block/tag filter narrows the set of trigger blocks.
                let mut narrowed = Self::Empty;
                for pred in preds {
                    let mut branch = Self::Empty;
                    branch.absorb_predicate(pred);
                    if let Self::Specific { blocks, tags } = branch {
                        // ORDER-FREE: inserts into a set
                        for b in blocks {
                            narrowed.insert_block_or_tag(&b);
                        }
                        // ORDER-FREE: inserts into a set
                        for t in tags {
                            narrowed.insert_block_or_tag(&format!("#{t}"));
                        }
                        break;
                    }
                }
                match narrowed {
                    Self::Specific { blocks, tags } => {
                        // ORDER-FREE: inserts into a set
                        for b in blocks {
                            self.insert_block_or_tag(&b);
                        }
                        // ORDER-FREE: inserts into a set
                        for t in tags {
                            self.insert_block_or_tag(&format!("#{t}"));
                        }
                    }
                    _ => *self = Self::Any,
                }
            }
            Some("minecraft:any_of") => {
                let Some(Tag::List(preds)) = tag.get("predicates") else {
                    *self = Self::Any;
                    return;
                };
                for pred in preds {
                    self.absorb_predicate(pred);
                    if matches!(self, Self::Any) {
                        return;
                    }
                }
            }
            _ => *self = Self::Any,
        }
    }

    fn finish(self, block_tags: Option<&HashMap<String, HashSet<String>>>) -> GuideHint {
        match self {
            Self::Empty => GuideHint::Empty,
            Self::Any => GuideHint::Any,
            Self::Specific { mut blocks, tags } => {
                if !tags.is_empty() {
                    let Some(block_tags) = block_tags else {
                        return GuideHint::Any;
                    };
                    // ORDER-FREE: unions members into a set
                    for tag in tags {
                        if let Some(members) = block_tags.get(&tag) {
                            blocks.extend(members.iter().cloned());
                        }
                    }
                }
                if blocks.is_empty() {
                    GuideHint::Empty
                } else {
                    GuideHint::Specific(blocks)
                }
            }
        }
    }
}

impl GuideHint {
    fn matches(&self, block_name: &str) -> bool {
        match self {
            Self::Empty => false,
            Self::Any => true,
            Self::Specific(blocks) => blocks.contains(block_name),
        }
    }
}

#[derive(Clone, Default)]
pub struct Transformers {
    transformers: FxHashMap<String, Vec<Transform>>, // LOOKUP
    extra: FxHashMap<String, Vec<Transform>>,        // LOOKUP
    wax_pairs: Vec<(Vec<String>, String)>,
    guide_hints: FxHashMap<String, GuideHint>, // LOOKUP
}

/// What the transformer reads of the world: the block state at an offset from
/// the clicked position, along with the clicked world origin and dimension bounds.
pub trait Around {
    fn state(&self, offset: [i32; 3]) -> BlockState;
    fn origin(&self) -> [i32; 3] {
        [0, 0, 0]
    }
    fn bounds(&self) -> WorldGenerationContext {
        WorldGenerationContext::new(-64, 384, 63)
    }
}

/// Build `StateProviderBindings` once per transformer load or sync batch.
pub fn provider_bindings<'r>(
    registry: &'r BlockRegistry,
    block_tags: Option<&HashMap<String, HashSet<String>>>,
) -> std::result::Result<StateProviderBindings<'r>, String> {
    let mut tags = BTreeMap::new(); // LOOKUP
    if let Some(block_tags) = block_tags {
        for (name, members) in block_tags {
            let known: Vec<String> = members
                .iter()
                .filter(|b| registry.default_state(b).is_some())
                .cloned()
                .collect();
            if let Ok(canon) = Identifier::parse(name) {
                tags.insert(canon.to_string(), known);
            }
        }
    }
    StateProviderBindings::new(registry, BTreeSet::new(), &tags).map_err(|e| e.to_string())
}

/// Collect any named `minecraft:worldgen/block_state_provider` JSON entries reachable from `value`
/// into `resources` so `StateProviderCatalog::provider` validates them with its shared budget.
fn collect_named_providers<'providers>(
    value: &Value,
    named_providers: &dyn Fn(&str) -> Option<&'providers Value>,
    resources: &mut BTreeMap<String, String>, // LOOKUP
) {
    if let Some(raw) = value.as_str() {
        if let Ok(canon) = Identifier::parse(raw) {
            let key = canon.to_string();
            if !resources.contains_key(&key)
                && let Some(target) = named_providers(&key)
                && let Ok(serialized) = serde_json::to_string(target)
            {
                resources.insert(key, serialized);
                collect_named_providers(target, named_providers, resources);
            }
        }
        return;
    }
    let Some(obj) = value.as_object() else {
        return;
    };
    let kind = obj
        .get("type")
        .and_then(Value::as_str)
        .and_then(|s| Identifier::parse(s).ok())
        .map(|id| id.to_string());
    match kind.as_deref() {
        Some("minecraft:rule_based") => {
            if let Some(fallback) = obj.get("fallback") {
                collect_named_providers(fallback, named_providers, resources);
            }
            if let Some(rules) = obj.get("rules").and_then(Value::as_array) {
                for rule in rules {
                    if let Some(then) = rule.get("then") {
                        collect_named_providers(then, named_providers, resources);
                    }
                }
            }
        }
        Some("minecraft:copy_properties") | Some("minecraft:randomized_int") => {
            if let Some(source) = obj.get("source") {
                collect_named_providers(source, named_providers, resources);
            }
        }
        Some("minecraft:rotated") => {
            if let Some(state) = obj.get("state") {
                collect_named_providers(state, named_providers, resources);
            }
        }
        _ => {}
    }
}

/// Expand validated named provider references into self-contained JSON for network/NBT projection
/// (clients do not receive `minecraft:worldgen/block_state_provider`). Only called after
/// `StateProviderCatalog::provider` has already verified the provider graph is acyclic and valid.
fn inline_named_providers<'providers>(
    value: &Value,
    named_providers: &dyn Fn(&str) -> Option<&'providers Value>,
) -> Value {
    if let Some(raw) = value.as_str()
        && let Ok(canon) = Identifier::parse(raw)
        && let Some(target) = named_providers(&canon.to_string())
    {
        return inline_named_providers(target, named_providers);
    }
    let Some(obj) = value.as_object() else {
        return value.clone();
    };
    let kind = obj
        .get("type")
        .and_then(Value::as_str)
        .and_then(|s| Identifier::parse(s).ok())
        .map(|id| id.to_string());
    let mut out = obj.clone();
    match kind.as_deref() {
        Some("minecraft:rule_based") => {
            if let Some(fallback) = out.get("fallback").cloned() {
                out.insert(
                    "fallback".to_owned(),
                    inline_named_providers(&fallback, named_providers),
                );
            }
            if let Some(Value::Array(rules)) = out.get_mut("rules") {
                for rule in rules {
                    if let Some(rule_obj) = rule.as_object_mut()
                        && let Some(then) = rule_obj.get("then").cloned()
                    {
                        rule_obj.insert(
                            "then".to_owned(),
                            inline_named_providers(&then, named_providers),
                        );
                    }
                }
            }
        }
        Some("minecraft:copy_properties") | Some("minecraft:randomized_int") => {
            if let Some(source) = out.get("source").cloned() {
                out.insert(
                    "source".to_owned(),
                    inline_named_providers(&source, named_providers),
                );
            }
        }
        Some("minecraft:rotated") => {
            if let Some(state) = out.get("state").cloned() {
                out.insert(
                    "state".to_owned(),
                    inline_named_providers(&state, named_providers),
                );
            }
        }
        _ => {}
    }
    Value::Object(out)
}

/// Project a validated `BlockStateProvider` JSON tree into NBT once at decode time, inlining
/// named provider references and omitting any ignored JSON `null` values so `Transform::to_tag`
/// never performs a second fallible conversion.
fn project_provider_to_tag<'providers>(
    value: &Value,
    named_providers: &dyn Fn(&str) -> Option<&'providers Value>,
) -> std::result::Result<Tag, String> {
    let inlined = inline_named_providers(value, named_providers);
    json_value_to_tag(&inlined, 0)
        .map_err(|e| format!("block_state_provider: {e}"))?
        .ok_or_else(|| "block_state_provider: cannot be null".to_owned())
}

fn json_value_to_tag(value: &Value, depth: usize) -> std::result::Result<Option<Tag>, String> {
    const MAX_NBT_DEPTH: usize = 512;
    match value {
        Value::Null => Ok(None),
        Value::Bool(b) => Ok(Some(Tag::Byte(i8::from(*b)))),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                if let Ok(v) = i32::try_from(i) {
                    Ok(Some(Tag::Int(v)))
                } else {
                    Ok(Some(Tag::Long(i)))
                }
            } else if let Some(u) = n.as_u64() {
                Ok(Some(Tag::Long(u as i64)))
            } else if let Some(f) = n.as_f64().filter(|f| f.is_finite()) {
                Ok(Some(Tag::Double(f.to_bits())))
            } else {
                Err("non-finite number".into())
            }
        }
        Value::String(s) => Ok(Some(Tag::String(s.as_str().into()))),
        Value::Array(arr) => {
            if depth + 1 > MAX_NBT_DEPTH {
                return Err("NBT nesting exceeds 512 containers".into());
            }
            let mut out = Vec::with_capacity(arr.len());
            for item in arr {
                if let Some(tag) = json_value_to_tag(item, depth + 1)? {
                    out.push(tag);
                }
            }
            Ok(Some(Tag::List(out)))
        }
        Value::Object(map) => {
            if depth + 1 > MAX_NBT_DEPTH {
                return Err("NBT nesting exceeds 512 containers".into());
            }
            let mut out = Compound::new();
            for (k, v) in map {
                if let Some(tag) = json_value_to_tag(v, depth + 1)? {
                    out.insert(k.as_str().into(), tag);
                }
            }
            Ok(Some(Tag::Compound(out)))
        }
    }
}

/// Validate predicate offsets in a raw provider JSON before a `BlockRegistry` is available
/// (`StateTestingPredicate.stateTestingCodec` / `Vec3i.offsetCodec(16)`).
fn validate_provider_syntax(value: &Value) -> std::result::Result<(), String> {
    if let Some(id) = value.as_str() {
        Identifier::parse(id).map_err(|e| format!("invalid provider id {id}: {e}"))?;
        return Ok(());
    }
    let Some(obj) = value.as_object() else {
        return Err("a block state provider must be an object or registered provider id".into());
    };
    if let Some(rules) = obj.get("rules").and_then(Value::as_array) {
        for rule in rules {
            if let Some(pred) = rule.get("if_true") {
                validate_predicate_offsets(pred)?;
            }
            if let Some(then) = rule.get("then") {
                validate_provider_syntax(then)?;
            }
        }
    }
    if let Some(fallback) = obj.get("fallback") {
        validate_provider_syntax(fallback)?;
    }
    if let Some(source) = obj.get("source") {
        validate_provider_syntax(source)?;
    }
    Ok(())
}

fn validate_predicate_offsets(value: &Value) -> std::result::Result<(), String> {
    let Some(obj) = value.as_object() else {
        return Ok(());
    };
    if let Some(offset) = obj.get("offset") {
        let arr = offset
            .as_array()
            .filter(|l| l.len() == 3)
            .ok_or_else(|| "offset: three ints in -16..=16 are required".to_owned())?;
        for entry in arr {
            let valid = entry
                .as_i64()
                .and_then(|v| i32::try_from(v).ok())
                .is_some_and(|v| (-16..=16).contains(&v));
            if !valid {
                return Err("offset: three ints in -16..=16 are required".to_owned());
            }
        }
    }
    if let Some(preds) = obj.get("predicates").and_then(Value::as_array) {
        for pred in preds {
            validate_predicate_offsets(pred)?;
        }
    }
    if let Some(pred) = obj.get("predicate") {
        validate_predicate_offsets(pred)?;
    }
    Ok(())
}

/// Shared envelope fields of one `BlockTransformData` (everything except `provider`).
struct TransformEnvelope {
    disallowed_faces: Vec<String>,
    sound: String,
    particle: String,
    loot: Option<String>,
    drop_strategy: String,
    update_from_neighbors: bool,
    transform_type: String,
    consume_on_use: bool,
    damage: u32,
}

fn parse_envelope(
    t: &Value,
    sound_exists: &dyn Fn(&str) -> bool,
) -> std::result::Result<TransformEnvelope, String> {
    if !t.is_object() {
        return Err("not a map".into());
    }
    let choice =
        |key: &str, allowed: &[&str], default: &str| -> std::result::Result<String, String> {
            match t.get(key) {
                None => Ok(default.to_owned()),
                Some(v) => v
                    .as_str()
                    .filter(|s| allowed.contains(s))
                    .map(str::to_owned)
                    .ok_or(format!("{key}: expected one of {allowed:?}")),
            }
        };
    let flag = |key: &str| -> std::result::Result<bool, String> {
        t.get(key).map_or(Ok(true), |v| {
            v.as_bool().ok_or(format!("{key}: not a boolean"))
        })
    };
    let identifier = |key: &str, v: &Value| -> std::result::Result<String, String> {
        let s = v.as_str().ok_or(format!("{key}: not a string"))?;
        Ok(Identifier::parse(s)
            .map_err(|e| format!("{key}: {e}"))?
            .to_string())
    };
    // `SoundEvent.CODEC`: default `SoundEvents.EMPTY` (`minecraft:intentionally_empty`),
    // a canonical registered sound holder name, or an inline `{sound_id}` event.
    let sound = match t.get("sound") {
        None => "minecraft:intentionally_empty".to_owned(),
        Some(Value::String(name)) => {
            let canon = Identifier::parse(name)
                .map_err(|e| format!("sound: {e}"))?
                .to_string();
            if !sound_exists(&canon) {
                return Err(format!("sound: unknown holder {canon}"));
            }
            canon
        }
        Some(Value::Object(inline)) => identifier(
            "sound.sound_id",
            inline.get("sound_id").unwrap_or(&Value::Null),
        )?,
        Some(_) => return Err("sound: not a sound event".into()),
    };
    let disallowed_faces = match t.get("disallowed_faces") {
        None => Vec::new(),
        Some(faces) => faces
            .as_array()
            .ok_or("disallowed_faces: not a list")?
            .iter()
            .map(|face| {
                face.as_str()
                    .filter(|f| ["down", "up", "north", "south", "west", "east"].contains(f))
                    .map(str::to_owned)
                    .ok_or(format!("disallowed_faces: unknown direction {face}"))
            })
            .collect::<std::result::Result<_, _>>()?,
    };
    let damage = match t.get("item_damage_per_use") {
        None => 0,
        Some(v) => v
            .as_i64()
            .and_then(|v| u32::try_from(v).ok())
            .filter(|v| i32::try_from(*v).is_ok())
            .ok_or("item_damage_per_use: a non-negative int is required")?,
    };
    Ok(TransformEnvelope {
        disallowed_faces,
        sound,
        particle: choice("particle", &["none", "scrape", "wax_on", "wax_off"], "none")?,
        loot: t.get("loot").map(|v| identifier("loot", v)).transpose()?,
        drop_strategy: choice(
            "drop_strategy",
            &["clicked_face", "from_middle"],
            "from_middle",
        )?,
        update_from_neighbors: flag("update_from_neighbors")?,
        transform_type: choice(
            "transform_type",
            &["single_block", "copper_chest"],
            "single_block",
        )?,
        consume_on_use: flag("consume_on_use")?,
        damage,
    })
}

/// Decode one `BlockTransformer.BlockTransformData` JSON object using pre-bound
/// [`StateProviderBindings`], resolving named `minecraft:worldgen/block_state_provider`
/// references and validating predicate blocks and sound holders.
pub fn parse_transform_bound<'providers>(
    t: &Value,
    bindings: &StateProviderBindings<'_>,
    named_providers: &dyn Fn(&str) -> Option<&'providers Value>,
    sound_exists: &dyn Fn(&str) -> bool,
) -> std::result::Result<Transform, String> {
    let env = parse_envelope(t, sound_exists)?;
    let raw_provider = t
        .get("block_state_provider")
        .ok_or("block_state_provider: missing")?;
    let mut resources = BTreeMap::new(); // LOOKUP
    collect_named_providers(raw_provider, named_providers, &mut resources);
    let catalog = StateProviderCatalog::from_resources(&resources)
        .map_err(|e| format!("block_state_provider: {e}"))?;
    let provider_str =
        serde_json::to_string(raw_provider).map_err(|e| format!("block_state_provider: {e}"))?;
    let provider = catalog
        .provider(&provider_str, bindings)
        .map_err(|e| format!("block_state_provider: {e}"))?;
    let provider_tag = project_provider_to_tag(raw_provider, named_providers)?;
    Ok(Transform {
        provider,
        provider_tag,
        disallowed_faces: env.disallowed_faces,
        sound: env.sound,
        particle: env.particle,
        loot: env.loot,
        drop_strategy: env.drop_strategy,
        update_from_neighbors: env.update_from_neighbors,
        transform_type: env.transform_type,
        consume_on_use: env.consume_on_use,
        damage: env.damage,
    })
}

/// Decode one `BlockTransformer.BlockTransformData` JSON object against `registry`,
/// resolving named `minecraft:worldgen/block_state_provider` references and validating
/// predicate blocks and sound holders.
pub fn parse_transform<'providers>(
    value: &Value,
    registry: &BlockRegistry,
    named_providers: &dyn Fn(&str) -> Option<&'providers Value>,
    sound_exists: &dyn Fn(&str) -> bool,
) -> std::result::Result<Transform, String> {
    let bindings = provider_bindings(registry, None)?;
    parse_transform_bound(value, &bindings, named_providers, sound_exists)
}

/// `BlockTransformer.DIRECT_CODEC`: one to 200 `BlockTransformData`.
fn transforms_bound<'providers>(
    value: &Value,
    bindings: &StateProviderBindings<'_>,
    named_providers: &dyn Fn(&str) -> Option<&'providers Value>,
    sound_exists: &dyn Fn(&str) -> bool,
) -> std::result::Result<Vec<Transform>, String> {
    let list = value.as_array().ok_or("not a list")?;
    if !(1..=200).contains(&list.len()) {
        return Err(format!(
            "a list of 1 to 200 transforms is required, found {}",
            list.len()
        ));
    }
    list.iter()
        .enumerate()
        .map(|(index, t)| {
            parse_transform_bound(t, bindings, named_providers, sound_exists)
                .map_err(|e| format!("[{index}]: {e}"))
        })
        .collect()
}

/// `BlockState.withPropertiesOf`: the properties both blocks have.
fn with_properties_of(
    registry: &BlockRegistry,
    mut state: BlockState,
    old: &BlockState,
) -> Option<BlockState> {
    let defaults = registry
        .default_state(&state.name)
        .and_then(|id| registry.state(id))?;
    for (k, v) in &old.properties {
        if defaults.properties.contains_key(k) {
            let mut candidate = state.clone();
            candidate.properties.insert(k.clone(), v.clone());
            if registry.resolve(&candidate).is_ok() {
                state = candidate;
            }
        }
    }
    Some(state)
}

impl Transform {
    /// Encode this validated `BlockTransformData` into canonical NeoForge NBT form using the
    /// provider `Tag` projected at decode time (no fallible re-conversion).
    pub fn to_tag(&self) -> Tag {
        let mut fields = vec![
            ("block_state_provider", self.provider_tag.clone()),
            ("sound", Tag::String(self.sound.as_str().into())),
            ("particle", Tag::String(self.particle.as_str().into())),
            (
                "drop_strategy",
                Tag::String(self.drop_strategy.as_str().into()),
            ),
            (
                "update_from_neighbors",
                Tag::Byte(i8::from(self.update_from_neighbors)),
            ),
            (
                "transform_type",
                Tag::String(self.transform_type.as_str().into()),
            ),
            ("consume_on_use", Tag::Byte(i8::from(self.consume_on_use))),
            ("item_damage_per_use", Tag::Int(self.damage as i32)),
        ];
        if !self.disallowed_faces.is_empty() {
            fields.push((
                "disallowed_faces",
                Tag::List(
                    self.disallowed_faces
                        .iter()
                        .map(|f| Tag::String(f.as_str().into()))
                        .collect(),
                ),
            ));
        }
        if let Some(loot) = &self.loot {
            fields.push(("loot", Tag::String(loot.as_str().into())));
        }
        Tag::compound(fields)
    }
}

/// Build one NeoForge `DataMapHooks.onDataMapsUpdated` generated axe transform (`from` -> default
/// state of `to`, no property copy, `damage = 1`, `consume_on_use = true`, `update_from_neighbors = true`).
pub fn generated_axe_transform(
    from: &str,
    to: &str,
    sound: &str,
    particle: &str,
    bindings: &StateProviderBindings<'_>,
) -> Option<Transform> {
    let provider_json = serde_json::json!({
        "type": "minecraft:rule_based",
        "rules": [{
            "if_true": {
                "type": "minecraft:matching_blocks",
                "blocks": from
            },
            "then": { "id": to }
        }]
    });
    let provider_str = serde_json::to_string(&provider_json).ok()?;
    let provider = BlockStateProvider::from_json(&provider_str, bindings).ok()?;
    let provider_tag = project_provider_to_tag(&provider_json, &|_| None).ok()?;
    Some(Transform {
        provider,
        provider_tag,
        disallowed_faces: Vec::new(),
        sound: sound.to_owned(),
        particle: particle.to_owned(),
        loot: None,
        drop_strategy: "from_middle".to_owned(),
        update_from_neighbors: true,
        transform_type: "single_block".to_owned(),
        consume_on_use: true,
        damage: 1,
    })
}

/// Shared NeoForge `DataMapHooks` precedence assembler used by both server pack loading and
/// client synced data-map assembly: `neoforge:block_transform_appenders` -> generated
/// `neoforge:oxidizables` / `neoforge:waxables` axe rules -> `neoforge:transformables`.
pub fn assemble_extra_transformers(
    appenders: impl IntoIterator<Item = (String, Vec<Transform>)>,
    oxidizables: &[(String, String)],
    waxables: &[(String, String)],
    transformables: impl IntoIterator<Item = (String, Transform)>,
    bindings: &StateProviderBindings<'_>,
) -> HashMap<String, Vec<Transform>> {
    let mut extra: HashMap<String, Vec<Transform>> = HashMap::new();
    for (transformer_id, items) in appenders {
        extra.entry(transformer_id).or_default().extend(items);
    }
    if !oxidizables.is_empty() || !waxables.is_empty() {
        let axe = extra.entry("minecraft:axe".to_owned()).or_default();
        for (from, to) in oxidizables {
            if let Some(t) =
                generated_axe_transform(from, to, "minecraft:item.axe.scrape", "scrape", bindings)
            {
                axe.push(t);
            }
        }
        for (from, to) in waxables {
            if let Some(t) =
                generated_axe_transform(from, to, "minecraft:item.axe.wax_off", "wax_off", bindings)
            {
                axe.push(t);
            }
        }
    }
    for (transformer_id, transform) in transformables {
        extra.entry(transformer_id).or_default().push(transform);
    }
    extra
}

/// Decode one canonical synced `BlockTransformData` NBT compound through the same
/// [`parse_transform_bound`] implementation used on the server.
pub fn parse_transform_tag_bound(
    tag: &Tag,
    bindings: &StateProviderBindings<'_>,
) -> std::result::Result<Transform, String> {
    let mut value = sunrise_core::json_nbt::JsonTag::for_projection(tag)
        .map_err(|error| error.to_string())?
        .to_json();
    if let Some(obj) = value.as_object_mut() {
        for key in ["update_from_neighbors", "consume_on_use"] {
            if let Some(n) = obj.get(key).and_then(Value::as_i64) {
                obj.insert(key.to_owned(), Value::Bool(n != 0));
            }
        }
    }
    parse_transform_bound(&value, bindings, &|_| None, &|_| true)
}

/// Convenience wrapper for tests decoding one synced `BlockTransformData` NBT compound.
pub fn parse_transform_tag(
    tag: &Tag,
    registry: &BlockRegistry,
) -> std::result::Result<Transform, String> {
    let bindings = provider_bindings(registry, None)?;
    parse_transform_tag_bound(tag, &bindings)
}

/// Build client-side effective extra transformers from synced built-in data-map rows through
/// [`assemble_extra_transformers`].
pub fn build_extra_from_synced_maps(
    appenders: Option<&[(String, Tag)]>,
    oxidizables: Option<&[(String, Tag)]>,
    waxables: Option<&[(String, Tag)]>,
    transformables: Option<&[(String, Tag)]>,
    registry: &BlockRegistry,
    block_tags: Option<&HashMap<String, HashSet<String>>>,
    rank: impl Fn(&str) -> u32,
) -> std::result::Result<HashMap<String, Vec<Transform>>, String> {
    let bindings = provider_bindings(registry, block_tags)?;
    let mut decoded_appenders: Vec<(String, Vec<Transform>)> = Vec::new();
    if let Some(rows) = appenders {
        for (transformer_id, tag) in rows {
            let Tag::List(items) = tag else {
                return Err(format!(
                    "neoforge:block_transform_appenders ({transformer_id}): expected list"
                ));
            };
            let mut list = Vec::with_capacity(items.len());
            for item in items {
                list.push(parse_transform_tag_bound(item, &bindings)?);
            }
            decoded_appenders.push((transformer_id.clone(), list));
        }
    }

    let extract_generated = |rows: Option<&[(String, Tag)]>,
                             field: &str|
     -> std::result::Result<Vec<(String, String)>, String> {
        let mut out: Vec<(u32, String, String)> = Vec::new();
        for (block, tag) in rows.into_iter().flatten() {
            if !matches!(tag, Tag::Compound(_)) {
                continue;
            }
            let generate = !matches!(tag.get("generate_block_transform"), Some(Tag::Byte(0)));
            if !generate {
                continue;
            }
            let Some(Tag::String(target)) = tag.get(field) else {
                continue;
            };
            let target = target
                .to_string()
                .map_err(|_| format!("invalid UTF-16 block id in {field} for {block}"))?;
            out.push((rank(block), target, block.clone()));
        }
        out.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.2.cmp(&b.2)));
        Ok(out.into_iter().map(|(_, from, to)| (from, to)).collect())
    };
    let ox_pairs = extract_generated(oxidizables, "next_oxidation_stage")?;
    let wax_pairs = extract_generated(waxables, "waxed")?;

    let mut decoded_transformables: Vec<(String, Transform)> = Vec::new();
    if let Some(rows) = transformables {
        for (block_id, tag) in rows {
            if !matches!(tag, Tag::Compound(_)) {
                return Err(format!(
                    "neoforge:transformables ({block_id}): expected compound"
                ));
            }
            if let (Some(Tag::String(transformer_id)), Some(data)) =
                (tag.get("transformer"), tag.get("transform_data"))
            {
                let transformer_id = transformer_id.to_string().map_err(|_| {
                    format!("neoforge:transformables ({block_id}): invalid UTF-16 transformer id")
                })?;
                let parsed = parse_transform_tag_bound(data, &bindings)?;
                decoded_transformables.push((transformer_id, parsed));
            } else if let Some(Tag::Compound(by_id)) = tag.get("transformers") {
                for (transformer_id, data) in by_id {
                    let transformer_id = transformer_id.to_string().map_err(|_| {
                        format!(
                            "neoforge:transformables ({block_id}): invalid UTF-16 transformer id"
                        )
                    })?;
                    let parsed = parse_transform_tag_bound(data, &bindings)?;
                    decoded_transformables.push((transformer_id, parsed));
                }
            } else {
                return Err(format!(
                    "neoforge:transformables ({block_id}): expected transformer/transform_data or transformers"
                ));
            }
        }
    }

    Ok(assemble_extra_transformers(
        decoded_appenders,
        &ox_pairs,
        &wax_pairs,
        decoded_transformables,
        &bindings,
    ))
}

struct AroundWorld<'a> {
    items: &'a Items,
    registry: &'a BlockRegistry,
    around: &'a dyn Around,
    origin: [i32; 3],
    bounds: WorldGenerationContext,
    air: BlockStateId,
}

impl AroundWorld<'_> {
    fn offset(&self, position: [i32; 3]) -> [i32; 3] {
        [
            position[0].saturating_sub(self.origin[0]),
            position[1].saturating_sub(self.origin[1]),
            position[2].saturating_sub(self.origin[2]),
        ]
    }
    fn state_id(&self, position: [i32; 3]) -> BlockStateId {
        let state = self.around.state(self.offset(position));
        self.registry.resolve(&state).unwrap_or(self.air)
    }
}

impl FeatureWorld for AroundWorld<'_> {
    type Error = ();
    fn block(&mut self, position: [i32; 3]) -> Result<BlockStateId, ()> {
        Ok(self.state_id(position))
    }
    fn set_block(&mut self, _: [i32; 3], _: BlockStateId, _: i32) -> Result<bool, ()> {
        Ok(false)
    }
}

impl PlacementContext for AroundWorld<'_> {
    fn generation(&self) -> WorldGenerationContext {
        self.bounds
    }
    fn min_y(&mut self) -> Result<i32, PlacementQueryError> {
        Ok(self.bounds.min_y)
    }
    fn height(&mut self, _: HeightmapType, _: i32, _: i32) -> Result<i32, PlacementQueryError> {
        Err(PlacementQueryError::Unavailable)
    }
    fn block_state(&mut self, position: [i32; 3]) -> Result<BlockStateId, PlacementQueryError> {
        Ok(self.state_id(position))
    }
    fn block_matches_tag(
        &mut self,
        position: [i32; 3],
        tag: &str,
    ) -> Result<bool, PlacementQueryError> {
        let state = self.around.state(self.offset(position));
        Ok(self
            .items
            .block_tags
            .get(tag)
            .is_some_and(|members| members.contains(&state.name)))
    }
}

fn extract_wax_pairs(
    transformers: &FxHashMap<String, Vec<Transform>>, // LOOKUP
) -> Vec<(Vec<String>, String)> {
    let mut pairs = Vec::new();
    for transform in transformers // ORDER-FREE: keyed get; pairs keep the Vec order
        .get("minecraft:axe")
        .into_iter()
        .flatten()
        .filter(|t| t.particle == "wax_off")
    {
        let Some(Tag::List(rules)) = transform.provider_tag.get("rules") else {
            continue;
        };
        for rule in rules {
            let Some(pred) = rule.get("if_true") else {
                continue;
            };
            let is_matching_blocks = pred.get("type").and_then(tag_ident).as_deref()
                == Some("minecraft:matching_blocks");
            if !is_matching_blocks {
                continue;
            }
            let names: Vec<String> = match pred.get("blocks") {
                Some(Tag::String(_)) => pred
                    .get("blocks")
                    .and_then(tag_ident)
                    .map(|id| vec![id])
                    .unwrap_or_default(),
                Some(Tag::List(arr)) => arr.iter().filter_map(tag_ident).collect(),
                _ => continue,
            };
            let Some(then_obj) = rule.get("then") else {
                continue;
            };
            let is_copy = then_obj.get("type").and_then(tag_ident).as_deref()
                == Some("minecraft:copy_properties");
            if !is_copy {
                continue;
            }
            let unwaxed = then_obj.get("source").and_then(|s| {
                s.get("id")
                    .or_else(|| s.get("state").and_then(|st| st.get("id")))
                    .or_else(|| s.get("state"))
                    .and_then(tag_ident)
            });
            if !names.is_empty()
                && let Some(unwaxed) = unwaxed
            {
                pairs.push((names, unwaxed));
            }
        }
    }
    pairs
}

fn build_guide_hints(
    transformers: &FxHashMap<String, Vec<Transform>>, // LOOKUP
    extra: &FxHashMap<String, Vec<Transform>>,        // LOOKUP
    block_tags: Option<&HashMap<String, HashSet<String>>>,
) -> FxHashMap<String, GuideHint> {
    let mut builders: FxHashMap<String, GuideHintBuilder> = FxHashMap::default(); // LOOKUP
    // ORDER-FREE: per-id builders are independent
    for (id, list) in transformers.iter().chain(extra.iter()) {
        let hint = builders.entry(id.clone()).or_default();
        for t in list {
            hint.absorb_transform(t);
        }
    }
    builders
        .into_iter()
        .map(|(id, builder)| (id, builder.finish(block_tags)))
        .collect()
}

impl Transformers {
    /// `BlockTransformer.DIRECT_CODEC` over one pack file's value, as the registry load decodes it:
    /// any error refuses the load. Blocks and their states are checked against the block
    /// registry by [`Self::build`].
    pub fn validate(
        value: &Value,
        sound_exists: &dyn Fn(&str) -> bool,
    ) -> std::result::Result<(), String> {
        let list = value.as_array().ok_or("not a list")?;
        if !(1..=200).contains(&list.len()) {
            return Err(format!(
                "a list of 1 to 200 transforms is required, found {}",
                list.len()
            ));
        }
        for (index, t) in list.iter().enumerate() {
            parse_envelope(t, sound_exists).map_err(|e| format!("[{index}]: {e}"))?;
            let provider = t
                .get("block_state_provider")
                .ok_or_else(|| format!("[{index}]: block_state_provider: missing"))?;
            validate_provider_syntax(provider)
                .map_err(|e| format!("[{index}]: block_state_provider: {e}"))?;
        }
        Ok(())
    }

    /// The world's `block_transformer` registry: its entries as the load admitted them
    /// (`id` -> file value), with their blocks and states bound to `registry`.
    pub fn build<'a>(
        entries: impl IntoIterator<Item = (&'a str, &'a Value)>,
        registry: &BlockRegistry,
    ) -> std::result::Result<Self, String> {
        let bindings = provider_bindings(registry, None)?;
        let mut transformers = FxHashMap::default(); // LOOKUP
        for (id, value) in entries {
            let list = transforms_bound(value, &bindings, &|_| None, &|_| true)
                .map_err(|e| format!("{id}: {e}"))?;
            transformers.insert(id.to_owned(), list);
        }
        let wax_pairs = extract_wax_pairs(&transformers);
        let guide_hints = build_guide_hints(&transformers, &FxHashMap::default(), None); // LOOKUP
        Ok(Self {
            transformers,
            extra: FxHashMap::default(),
            wax_pairs,
            guide_hints,
        })
    }

    /// Attach data-map appended transforms (`neoforge:block_transform_appenders` -> generated
    /// oxidizables/waxables -> `neoforge:transformables`) evaluated after each transformer's
    /// base list, and resolve tag-backed HUD hints into the load-time table.
    pub fn with_extra(
        mut self,
        extra: HashMap<String, Vec<Transform>>,
        block_tags: Option<&HashMap<String, HashSet<String>>>,
    ) -> Self {
        self.extra = extra.into_iter().collect(); // ORDER-FREE: re-keys into a lookup map
        self.guide_hints = build_guide_hints(&self.transformers, &self.extra, block_tags);
        self
    }

    /// Fast O(1) load-time hint for HUD prompts: whether `id` has any rule that may act on
    /// `block_name`, without walking transformer lists, predicates, or block tags during draw.
    pub fn may_transform_hint(&self, id: &str, block_name: &str) -> bool {
        self.guide_hints
            .get(id)
            .is_some_and(|hint| hint.matches(block_name))
    }

    /// `BlockTransformer.transformBlock` without the world writes: the first
    /// transform that allows the clicked face and provides a state, with its
    /// index, evaluated against the caller's RNG and clicked world origin.
    pub fn apply_with_random<'a, R: RandomSource>(
        &'a self,
        items: &Items,
        registry: &BlockRegistry,
        id: &str,
        face: &str,
        around: &dyn Around,
        rng: &mut R,
    ) -> Option<(usize, &'a Transform, BlockState)> {
        let base = self.transformers.get(id).map(Vec::as_slice).unwrap_or(&[]);
        let extra = self.extra.get(id).map(Vec::as_slice).unwrap_or(&[]);
        if base.is_empty() && extra.is_empty() {
            return None;
        }
        let air = registry
            .default_state("minecraft:air")
            .unwrap_or(BlockStateId(0));
        let origin = around.origin();
        let mut world = AroundWorld {
            items,
            registry,
            around,
            origin,
            bounds: around.bounds(),
            air,
        };
        base.iter()
            .chain(extra.iter())
            .enumerate()
            .filter(|(_, t)| !t.disallowed_faces.iter().any(|f| f == face))
            .find_map(|(i, t)| {
                let state_id = t
                    .provider
                    .get_optional_state(&mut world, rng, origin)
                    .ok()??;
                let state = registry.state(state_id)?.clone();
                Some((i, t, state))
            })
    }

    /// Convenience wrapper for unit tests without a live level random.
    pub fn apply<'a>(
        &'a self,
        items: &Items,
        registry: &BlockRegistry,
        id: &str,
        face: &str,
        around: &dyn Around,
    ) -> Option<(usize, &'a Transform, BlockState)> {
        let mut rng = LegacyRandom::new(0);
        self.apply_with_random(items, registry, id, face, around, &mut rng)
    }

    /// `HoneycombItem.getWaxed`: the waxed twin of a copper block, found from
    /// the axe's wax-off transforms (`WAX_OFF_BY_BLOCK` is the inverse of
    /// `WAXABLES`).
    pub fn waxed(&self, registry: &BlockRegistry, old: &BlockState) -> Option<BlockState> {
        let (names, _) = self
            .wax_pairs
            .iter()
            .find(|(_, unwaxed)| unwaxed == &old.name)?;
        let target = registry.state(registry.default_state(names.first()?)?)?;
        with_properties_of(registry, target.clone(), old)
    }

    /// `HoneycombItem.WAX_OFF_BY_BLOCK`: the unwaxed twin of `old`, read
    /// from the same axe rules as `waxed`, with shared properties copied.
    pub fn unwaxed(&self, registry: &BlockRegistry, old: &BlockState) -> Option<BlockState> {
        let (_, unwaxed) = self
            .wax_pairs
            .iter()
            .find(|(names, _)| names.contains(&old.name))?;
        let target = registry.state(registry.default_state(unwaxed)?)?;
        with_properties_of(registry, target.clone(), old)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use sunrise_core::nbt::Tag;

    /// air, stone and dirt.
    fn registry() -> BlockRegistry {
        let state = |id: &str| Tag::compound([("id", Tag::String(id.into()))]);
        BlockRegistry::from_nbt(&Tag::compound([
            ("DataVersion", Tag::Int(sunrise_world::DATA_VERSION)),
            (
                "states",
                Tag::List(vec![
                    state("minecraft:air"),
                    state("minecraft:stone"),
                    state("minecraft:dirt"),
                ]),
            ),
            (
                "defaults",
                Tag::compound([
                    ("minecraft:air", Tag::Int(0)),
                    ("minecraft:stone", Tag::Int(1)),
                    ("minecraft:dirt", Tag::Int(2)),
                ]),
            ),
        ]))
        .unwrap()
    }

    struct Stone;
    impl Around for Stone {
        fn state(&self, _: [i32; 3]) -> BlockState {
            BlockState {
                name: "minecraft:stone".into(),
                properties: Default::default(),
            }
        }
    }

    fn hammer(loot: &str) -> Value {
        json!([{
            "block_state_provider": {"type": "minecraft:rule_based", "rules": [{
                "if_true": {"type": "minecraft:matching_blocks", "blocks": "minecraft:stone"},
                "then": {"id": "minecraft:dirt"}
            }]},
            "sound": {"sound_id": "test:hammer"},
            "loot": loot,
            "drop_strategy": "clicked_face",
            "item_damage_per_use": 3
        }])
    }

    #[test]
    fn a_pack_entry_is_a_transformer_with_its_own_loot_table_and_drop_strategy() {
        let registry = registry();
        let entry = hammer("test:hammer_drops");
        let transformers = Transformers::build([("test:hammer", &entry)], &registry).unwrap();
        let (index, transform, state) = transformers
            .apply(&Items::default(), &registry, "test:hammer", "up", &Stone)
            .unwrap();
        assert_eq!((index, state.name.as_str()), (0, "minecraft:dirt"));
        assert_eq!(transform.loot.as_deref(), Some("test:hammer_drops"));
        assert_eq!(transform.drop_strategy, "clicked_face");
        assert_eq!(transform.damage, 3);
        assert!(transformers.may_transform_hint("test:hammer", "minecraft:stone"));
        assert!(!transformers.may_transform_hint("test:hammer", "minecraft:dirt"));
        assert!(
            transformers
                .apply(&Items::default(), &registry, "minecraft:axe", "up", &Stone)
                .is_none()
        );
    }

    #[test]
    fn canonical_providers_fallback_rule_exhaustion_and_sound_defaults_round_trip() {
        let registry = registry();
        // 1. Omitted sound defaults to `minecraft:intentionally_empty` (`SoundEvents.EMPTY`),
        //    and unqualified sound names canonicalize before `sound_exists`.
        let simple = json!({
            "block_state_provider": {
                "type": "minecraft:simple",
                "state": "minecraft:dirt"
            }
        });
        let parsed_simple = parse_transform(&simple, &registry, &|_| None, &|_| true).unwrap();
        assert_eq!(parsed_simple.sound, "minecraft:intentionally_empty");

        let unqualified_sound = json!({
            "block_state_provider": {
                "type": "minecraft:weighted",
                "entries": [{ "data": "minecraft:dirt", "weight": 1 }]
            },
            "sound": "item.shovel.flatten"
        });
        let parsed_weighted = parse_transform(&unqualified_sound, &registry, &|_| None, &|id| {
            id == "minecraft:item.shovel.flatten"
        })
        .unwrap();
        assert_eq!(parsed_weighted.sound, "minecraft:item.shovel.flatten");

        // 2. Rule-based exhaustion + fallback: first rule matches stone, its nested rule_based
        //    yields None (requires dirt), so evaluation falls through to the provider's fallback
        //    rather than stopping at the first matched rule; survives NBT projection round-trip.
        let fallback_json = json!({
            "block_state_provider": {
                "type": "minecraft:rule_based",
                "fallback": { "type": "minecraft:simple", "state": "minecraft:dirt" },
                "rules": [{
                    "if_true": { "type": "minecraft:matching_blocks", "blocks": "minecraft:stone" },
                    "then": {
                        "type": "minecraft:rule_based",
                        "rules": [{
                            "if_true": { "type": "minecraft:matching_blocks", "blocks": "minecraft:dirt" },
                            "then": { "id": "minecraft:air" }
                        }]
                    }
                }]
            }
        });
        let parsed_fallback =
            parse_transform(&fallback_json, &registry, &|_| None, &|_| true).unwrap();
        let projected_tag = parsed_fallback.to_tag();
        let round_tripped = parse_transform_tag(&projected_tag, &registry).unwrap();
        let transformers = Transformers::default().with_extra(
            HashMap::from([
                ("test:fallback".to_owned(), vec![round_tripped]),
                ("test:weighted".to_owned(), vec![parsed_weighted]),
            ]),
            None,
        );
        let (_, _, state) = transformers
            .apply(&Items::default(), &registry, "test:fallback", "up", &Stone)
            .expect("rule exhaustion must fall through to fallback after NBT projection");
        assert_eq!(state.name, "minecraft:dirt");
        let (_, t_w, state_w) = transformers
            .apply(&Items::default(), &registry, "test:weighted", "up", &Stone)
            .expect("minecraft:weighted provider must evaluate");
        assert_eq!(state_w.name, "minecraft:dirt");
        assert_eq!(t_w.sound, "minecraft:item.shovel.flatten");
    }

    #[test]
    fn an_entry_that_names_an_unknown_block_or_breaks_the_codec_is_refused() {
        let registry = registry();
        let mut unknown = hammer("test:hammer_drops");
        unknown[0]["block_state_provider"]["rules"] = json!([{
            "if_true": {"type": "minecraft:matching_blocks", "blocks": "minecraft:stone"},
            "then": {"id": "minecraft:nonexistent"}
        }]);
        unknown[0]["block_state_provider"]["type"] = json!("minecraft:rule_based");
        let error = Transformers::build([("test:unknown", &unknown)], &registry)
            .err()
            .unwrap();
        assert!(error.contains("test:unknown"), "{error}");
        let mut bad = hammer("test:hammer_drops");
        bad[0]["drop_strategy"] = json!("from_the_side");
        assert!(
            Transformers::validate(&bad, &|_| true)
                .unwrap_err()
                .contains("drop_strategy")
        );
        assert!(Transformers::validate(&json!([]), &|_| true).is_err());

        // Vec3i.offsetCodec(16): -16..=16 accepted; out-of-range offsets refused.
        let mut edge = hammer("test:hammer_drops");
        edge[0]["block_state_provider"]["rules"][0]["if_true"]["offset"] = json!([-16, 0, 16]);
        assert!(Transformers::validate(&edge, &|_| true).is_ok());

        for bad_offset in [
            json!([17, 0, 0]),
            json!([0, -17, 0]),
            json!([i32::MAX, 0, 0]),
        ] {
            let mut invalid = hammer("test:hammer_drops");
            invalid[0]["block_state_provider"]["rules"][0]["if_true"]["offset"] = bad_offset;
            assert!(
                Transformers::validate(&invalid, &|_| true)
                    .unwrap_err()
                    .contains("offset"),
                "expected offset range refusal"
            );
        }
    }

    #[test]
    fn synced_maps_refuse_unpaired_surrogates_and_non_finite_numbers() {
        use sunrise_core::nbt::JavaString;
        let registry = registry();
        let bad_utf16 = JavaString(vec![0xd800]);
        let valid_transform = parse_transform(
            &hammer("test:hammer_drops")[0],
            &registry,
            &|_| None,
            &|_| true,
        )
        .unwrap()
        .to_tag();

        // Unpaired surrogate inside transform payload is refused by JsonTag::for_projection.
        let surrogate_payload = Tag::compound([
            (
                "block_state_provider",
                Tag::compound([("id", Tag::String("minecraft:dirt".into()))]),
            ),
            ("sound", Tag::String(bad_utf16.clone())),
        ]);
        let err = parse_transform_tag(&surrogate_payload, &registry)
            .err()
            .unwrap();
        assert!(
            err.contains("UTF-16"),
            "expected UTF-16 refusal, got: {err}"
        );

        // Non-finite float/double inside transform payload is refused by JsonTag::for_projection.
        for non_finite in [
            Tag::Float(f32::NAN.to_bits()),
            Tag::Double(f64::INFINITY.to_bits()),
        ] {
            let nan_payload = Tag::compound([
                (
                    "block_state_provider",
                    Tag::compound([("id", Tag::String("minecraft:dirt".into()))]),
                ),
                ("item_damage_per_use", non_finite),
            ]);
            let err = parse_transform_tag(&nan_payload, &registry).err().unwrap();
            assert!(
                err.contains("non-finite"),
                "expected non-finite refusal, got: {err}"
            );
        }

        // Unpaired surrogate in oxidizables target and transformables transformer id is refused.
        let bad_ox = vec![(
            "minecraft:stone".to_owned(),
            Tag::compound([("next_oxidation_stage", Tag::String(bad_utf16.clone()))]),
        )];
        assert!(
            build_extra_from_synced_maps(None, Some(&bad_ox), None, None, &registry, None, |_| 0)
                .is_err()
        );

        let bad_single_transformable = vec![(
            "minecraft:stone".to_owned(),
            Tag::compound([
                ("transformer", Tag::String(bad_utf16.clone())),
                ("transform_data", valid_transform.clone()),
            ]),
        )];
        assert!(
            build_extra_from_synced_maps(
                None,
                None,
                None,
                Some(&bad_single_transformable),
                &registry,
                None,
                |_| 0
            )
            .is_err()
        );

        let bad_map_transformable = vec![(
            "minecraft:stone".to_owned(),
            Tag::compound([(
                "transformers",
                Tag::Compound([(bad_utf16, valid_transform)].into()),
            )]),
        )];
        assert!(
            build_extra_from_synced_maps(
                None,
                None,
                None,
                Some(&bad_map_transformable),
                &registry,
                None,
                |_| 0
            )
            .is_err()
        );
    }
}
