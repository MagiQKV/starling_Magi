//! Pinned blockstate resource definitions, before registry binding and baking.
pub mod bind;
pub mod choice;
#[cfg(test)]
#[path = "blockstate_tests.rs"]
mod tests;
use crate::json::*;
use serde::{
    Deserializer,
    de::{MapAccess, Visitor},
};
use serde_json::value::RawValue;
use std::{collections::BTreeMap, fmt};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Variant {
    pub model: String,
    /// X, Y, Z rotations in quarter turns.
    pub rotations: [u8; 3],
    pub uv_lock: bool,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VariantSet {
    Single(Variant),
    Weighted(Vec<(Variant, i32)>),
    /// A choice by a client-side model property a mod registered ([`SELECT_KEY`]).
    Select(ModelSelect),
}
/// The key of a variant object that picks its models by a client-side model property a mod
/// registered (`RegisterBlockStateModelsEvent::register_model_property`) instead of naming one.
pub const SELECT_KEY: &str = "sunrise:select";
/// A [`SELECT_KEY`] object: the first case whose `when` holds the property's current value draws
/// its models, else the `fallback`. The arms are single or weighted variants, never selects.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelSelect {
    /// The registered property, `<namespace>:<path>`.
    pub property: String,
    pub cases: Vec<SelectCase>,
    /// Drawn when no case holds the value or the property answers nothing.
    pub fallback: Box<VariantSet>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SelectCase {
    /// The values this case draws for; each value is in one case only.
    pub when: Vec<String>,
    pub apply: VariantSet,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Term {
    pub value: String,
    pub negated: bool,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Condition {
    Or(Vec<Condition>),
    And(Vec<Condition>),
    Properties(BTreeMap<String, Vec<Term>>),
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Selector {
    pub condition: Option<Condition>,
    pub variant: VariantSet,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlockStateDefinition {
    /// Preserve resource order: overlapping variant selectors have order-sensitive
    /// native recovery behavior when bound to a registry.
    pub variants: Option<Vec<(String, VariantSet)>>,
    pub multipart: Option<Vec<Selector>>,
}
fn optional<'a>(fields: &Object<'a>, name: &str) -> Option<&'a RawValue> {
    fields.get(name).copied().filter(|v| v.get() != "null")
}
fn ordered_object(raw: &RawValue) -> Result<Vec<(String, &RawValue)>> {
    struct Ordered;
    impl<'de> Visitor<'de> for Ordered {
        type Value = Vec<(String, &'de RawValue)>;
        fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
            formatter.write_str("an object")
        }
        fn visit_map<M: MapAccess<'de>>(
            self,
            mut map: M,
        ) -> std::result::Result<Self::Value, M::Error> {
            let mut values: Self::Value = Vec::new();
            let mut indices = BTreeMap::new();
            while let Some((name, value)) = map.next_entry::<String, &'de RawValue>()? {
                if let Some(&index) = indices.get(&name) {
                    values[index] = (name, value);
                } else {
                    indices.insert(name.clone(), values.len());
                    values.push((name, value));
                }
            }
            Ok(values)
        }
    }
    Ok(serde_json::Deserializer::from_str(raw.get()).deserialize_map(Ordered)?)
}
/// The key of a blockstate file whose states a mod's definition type picks (NeoForge's
/// `CustomBlockModelDefinition`, registered through `RegisterBlockStateModels`).
pub const DEFINITION_TYPE: &str = "neoforge:definition_type";
/// A blockstate file as it reads: vanilla's variants and multipart, or a definition of a type
/// named by [`DEFINITION_TYPE`], which the mod that registered the type decodes.
#[derive(Clone, Debug, PartialEq)]
pub enum BlockStateFile {
    Vanilla(BlockStateDefinition),
    Typed {
        /// The definition type, `<namespace>:<path>`.
        kind: String,
        /// The file's whole JSON object, for the type's own decoding.
        config: serde_json::Value,
    },
}
impl BlockStateFile {
    /// Reads a blockstate file. A file without [`DEFINITION_TYPE`] costs one key lookup more
    /// than [`BlockStateDefinition::from_json`]; one with it is kept whole for its type.
    pub fn from_json(text: &str) -> Result<Self> {
        let raw = root(text)?;
        let fields = object(raw)?;
        let Some(kind) = fields.get(DEFINITION_TYPE) else {
            return BlockStateDefinition::from_fields(&fields).map(Self::Vanilla);
        };
        Ok(Self::Typed {
            kind: identifier(&string(kind)?)?,
            config: serde_json::from_str(raw.get())?,
        })
    }
}
fn root(text: &str) -> Result<&RawValue> {
    let raw: &RawValue = serde_json::from_str(text.strip_prefix('\u{feff}').unwrap_or(text))?;
    validate_number_tokens(raw)?;
    Ok(raw)
}
impl BlockStateDefinition {
    pub fn from_json(text: &str) -> Result<Self> {
        Self::from_fields(&object(root(text)?)?)
    }
    fn from_fields(fields: &Object<'_>) -> Result<Self> {
        let variants = optional(fields, "variants")
            .map(|v| {
                let values = ordered_object(v)?;
                if values.is_empty() {
                    return Err(error("empty variant map"));
                }
                values
                    .into_iter()
                    .map(|(key, value)| Ok((key, VariantSet::decode(value)?)))
                    .collect::<Result<Vec<_>>>()
            })
            .transpose()?;
        let multipart = optional(fields, "multipart")
            .map(|v| {
                let values = array(v)?;
                if values.is_empty() {
                    return Err(error("empty multipart list"));
                }
                values
                    .into_iter()
                    .map(|v| {
                        let fields = object(v)?;
                        Ok(Selector {
                            condition: optional(&fields, "when")
                                .map(Condition::decode)
                                .transpose()?,
                            variant: VariantSet::decode(required(&fields, "apply")?)?,
                        })
                    })
                    .collect::<Result<Vec<_>>>()
            })
            .transpose()?;
        if variants.is_none() && multipart.is_none() {
            return Err(error("no variants or multipart"));
        }
        Ok(Self {
            variants,
            multipart,
        })
    }
}
impl Variant {
    /// A variant a mod's definition type picks: `model` read as a variant's `model` is, and
    /// `turns` quarter turns about X, Y and Z, taken modulo four.
    pub fn new(model: &str, turns: [u8; 3], uv_lock: bool) -> Result<Self> {
        Ok(Self {
            model: identifier(model)?,
            rotations: turns.map(|turn| turn % 4),
            uv_lock,
        })
    }
    fn decode_fields(fields: &Object<'_>) -> Result<Self> {
        let mut rotations = [0; 3];
        for (target, name) in rotations.iter_mut().zip(["x", "y", "z"]) {
            let angle = optional(fields, name)
                .map(integer)
                .transpose()?
                .unwrap_or(0)
                .rem_euclid(360);
            if angle % 90 != 0 {
                return Err(error("model rotation must be a multiple of 90"));
            }
            *target = (angle / 90) as u8;
        }
        Ok(Self {
            model: identifier(&string(required(fields, "model")?)?)?,
            rotations,
            uv_lock: optional(fields, "uvlock")
                .map(|v| serde_json::from_str(v.get()))
                .transpose()?
                .unwrap_or(false),
        })
    }
}
impl VariantSet {
    /// Every variant this set can draw, whatever a select's property answers.
    pub fn each_variant<'a>(&'a self, f: &mut impl FnMut(&'a Variant)) {
        match self {
            Self::Single(variant) => f(variant),
            Self::Weighted(entries) => entries.iter().for_each(|(variant, _)| f(variant)),
            Self::Select(select) => {
                for case in &select.cases {
                    case.apply.each_variant(f);
                }
                select.fallback.each_variant(f);
            }
        }
    }
    /// The model properties this set's selects read.
    fn each_property<'a>(&'a self, f: &mut impl FnMut(&'a str)) {
        if let Self::Select(select) = self {
            f(&select.property);
        }
    }
    /// An arm of a select: a single or weighted variant, never another select.
    fn decode_arm(raw: &RawValue) -> Result<Self> {
        match Self::decode(raw)? {
            Self::Select(_) => Err(error("a select's case or fallback can't be a select")),
            arm => Ok(arm),
        }
    }
    fn decode_select(fields: &Object<'_>) -> Result<Self> {
        let select = object(required(fields, SELECT_KEY)?)?;
        let property = identifier(&string(required(&select, "property")?)?)?;
        let cases = array(required(&select, "cases")?)?;
        if cases.is_empty() {
            return Err(error("empty select cases"));
        }
        let mut seen = std::collections::BTreeSet::new();
        let cases = cases
            .into_iter()
            .map(|raw| {
                let fields = object(raw)?;
                let when = required(&fields, "when")?;
                let when = if when.get().starts_with('[') {
                    array(when)?
                        .into_iter()
                        .map(string)
                        .collect::<Result<Vec<_>>>()?
                } else {
                    vec![string(when)?]
                };
                if when.is_empty() {
                    return Err(error("empty select when"));
                }
                for value in &when {
                    if !seen.insert(value.clone()) {
                        return Err(error("duplicate select case value"));
                    }
                }
                Ok(SelectCase {
                    when,
                    apply: Self::decode_arm(required(&fields, "apply")?)?,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(Self::Select(ModelSelect {
            property,
            cases,
            fallback: Box::new(Self::decode_arm(required(&select, "fallback")?)?),
        }))
    }
    fn decode(raw: &RawValue) -> Result<Self> {
        if !raw.get().starts_with('[') {
            let fields = object(raw)?;
            if fields.contains_key(SELECT_KEY) {
                return Self::decode_select(&fields);
            }
            return Ok(Self::Single(Variant::decode_fields(&fields)?));
        }
        let values = array(raw)?;
        if values.is_empty() {
            return Err(error("empty weighted variants"));
        }
        let mut total = 0i32;
        let entries = values
            .into_iter()
            .map(|v| {
                let fields = object(v)?;
                let weight = optional(&fields, "weight")
                    .map(integer)
                    .transpose()?
                    .unwrap_or(1);
                if weight <= 0 {
                    return Err(error("nonpositive variant weight"));
                }
                total = total
                    .checked_add(weight)
                    .ok_or_else(|| error("variant weight overflow"))?;
                Ok((Variant::decode_fields(&fields)?, weight))
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(Self::Weighted(entries))
    }
}
impl BlockStateDefinition {
    /// The model properties this definition's selects read, one entry per select.
    pub fn select_properties(&self) -> Vec<&str> {
        let mut found = Vec::new();
        for set in self
            .variants
            .iter()
            .flatten()
            .map(|(_, set)| set)
            .chain(self.multipart.iter().flatten().map(|part| &part.variant))
        {
            set.each_property(&mut |name| found.push(name));
        }
        found
    }
}
impl Condition {
    fn decode(raw: &RawValue) -> Result<Self> {
        let fields = object(raw)?;
        if fields.len() == 1 {
            for name in ["OR", "AND"] {
                if let Some(raw) = fields.get(name)
                    && let Ok(values) = array(raw).and_then(|values| {
                        values
                            .into_iter()
                            .map(Self::decode)
                            .collect::<Result<Vec<_>>>()
                    })
                {
                    return Ok(if name == "OR" {
                        Self::Or(values)
                    } else {
                        Self::And(values)
                    });
                }
            }
        }
        if fields.is_empty() {
            return Err(error("empty property conditions"));
        }
        let tests = fields
            .into_iter()
            .map(|(key, raw)| {
                let value = match raw.get().as_bytes().first() {
                    Some(b'"') => string(raw)?,
                    Some(b't' | b'f') => raw.get().to_owned(),
                    _ => integer(raw)?.to_string(),
                };
                let terms = value
                    .split('|')
                    .map(|v| {
                        let negated = v.starts_with('!');
                        let value = v.strip_prefix('!').unwrap_or(v);
                        if value.is_empty() {
                            return Err(error("empty property term"));
                        }
                        Ok(Term {
                            value: value.to_owned(),
                            negated,
                        })
                    })
                    .collect::<Result<Vec<_>>>()?;
                Ok((key, terms))
            })
            .collect::<Result<_>>()?;
        Ok(Self::Properties(tests))
    }
}
