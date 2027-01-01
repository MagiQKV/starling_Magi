//! Shared `ExtraCodecs.PROPERTY_MAP` and `UUIDUtil.CODEC` decoders over NBT and JSON with DFU partial-result tracking.

use serde_json::{Map, Value as JsonValue};
use std::hash::Hash;
use sunrise_core::fast_hash::FxHashMap;
use sunrise_core::nbt::Tag;

/// `ExtraCodecs.MAX_PROPERTIES`: a property map holds at most 16 properties.
pub const MAX_PROFILE_PROPERTIES: usize = 16;
/// `ExtraCodecs.MAX_PROPERTY_NAME_LENGTH`, in UTF-16 units.
pub const MAX_PROPERTY_NAME_LENGTH: usize = 64;
/// `ExtraCodecs.MAX_PROPERTY_VALUE_LENGTH`, in UTF-16 units.
pub const MAX_PROPERTY_VALUE_LENGTH: usize = 32767;
/// `ExtraCodecs.MAX_PROPERTY_SIGNATURE_LENGTH`, in UTF-16 units.
pub const MAX_PROPERTY_SIGNATURE_LENGTH: usize = 1024;

/// One borrowed NBT profile property from an `ExtraCodecs.PROPERTY` record or unsigned map entry.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProfilePropertyNbt<'a> {
    pub name: &'a sunrise_core::nbt::JavaString,
    pub value: &'a sunrise_core::nbt::JavaString,
    pub signature: Option<&'a sunrise_core::nbt::JavaString>,
}

/// Decoded NBT `ExtraCodecs.PROPERTY_MAP` properties in `PropertyMap` order plus DFU `complete` flag.
#[non_exhaustive]
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PropertyMapNbt<'a> {
    pub properties: Vec<ProfilePropertyNbt<'a>>,
    pub complete: bool,
}
impl<'a> PropertyMapNbt<'a> {
    /// `PropertyMap.EMPTY`: no properties, decoded without error.
    pub fn empty() -> Self {
        Self {
            properties: Vec::new(),
            complete: true,
        }
    }
}

/// Decodes `ExtraCodecs.PROPERTY_MAP` from NBT with DFU partial results (`None` when no partial value exists).
pub fn property_map_nbt(properties: &Tag) -> Option<PropertyMapNbt<'_>> {
    let mut out = PropertyMapNbt {
        properties: Vec::new(),
        complete: true,
    };
    match properties {
        Tag::Compound(map) => {
            let mut names = 0;
            for (name, values) in map.iter() {
                let values: &[Tag] = match values {
                    Tag::List(values) => values,
                    Tag::ByteArray(a) => numbers_as_list(a.is_empty(), &mut out.complete),
                    Tag::IntArray(a) => numbers_as_list(a.is_empty(), &mut out.complete),
                    Tag::LongArray(a) => numbers_as_list(a.is_empty(), &mut out.complete),
                    // Any other tag: `NbtOps.getList` error, no partial value.
                    _ => {
                        out.complete = false;
                        continue;
                    }
                };
                names += 1;
                for value in values {
                    match value {
                        Tag::String(value) => out.properties.push(ProfilePropertyNbt {
                            name,
                            value,
                            signature: None,
                        }),
                        // Any other tag: `NbtOps.getStringValue` error, no partial value.
                        _ => out.complete = false,
                    }
                }
            }
            (names <= MAX_PROFILE_PROPERTIES).then_some(out)
        }
        Tag::List(list) => {
            for element in list {
                if out.properties.len() == MAX_PROFILE_PROPERTIES {
                    break;
                }
                match property_nbt(element) {
                    Some((property, complete)) => {
                        out.properties.push(property);
                        out.complete &= complete;
                    }
                    None => out.complete = false,
                }
            }
            out.complete &= list.len() <= MAX_PROFILE_PROPERTIES;
            out.properties = group_by_key(out.properties, |p| p.name.0.as_slice());
            Some(out)
        }
        Tag::ByteArray(a) => {
            numbers_as_list(a.is_empty(), &mut out.complete);
            Some(out)
        }
        Tag::IntArray(a) => {
            numbers_as_list(a.is_empty(), &mut out.complete);
            Some(out)
        }
        Tag::LongArray(a) => {
            numbers_as_list(a.is_empty(), &mut out.complete);
            Some(out)
        }
        // Any other tag: `NbtOps.getMap` and `getList` errors, no partial value.
        _ => None,
    }
}

/// Reads a typed NBT number array as an empty property/string list, marking non-empty arrays incomplete.
fn numbers_as_list(empty: bool, complete: &mut bool) -> &'static [Tag] {
    *complete &= empty;
    &[]
}

/// Decodes one `ExtraCodecs.PROPERTY` NBT record and its `complete` flag.
fn property_nbt(element: &Tag) -> Option<(ProfilePropertyNbt<'_>, bool)> {
    use sunrise_core::nbt::JavaString;
    /// `Codec.sizeLimitedString(max)`, in UTF-16 units.
    fn text<'a>(element: &'a Tag, key: &str, max: usize) -> Option<&'a JavaString> {
        match element.get(key) {
            Some(Tag::String(s)) if s.0.len() <= max => Some(s),
            // Absent, any other tag, or too long: an error with no partial value.
            _ => None,
        }
    }
    let name = text(element, "name", MAX_PROPERTY_NAME_LENGTH)?;
    let value = text(element, "value", MAX_PROPERTY_VALUE_LENGTH)?;
    // Strict optional signature: an invalid value drops only the signature and marks the result partial.
    let signature = text(element, "signature", MAX_PROPERTY_SIGNATURE_LENGTH);
    let complete = element.get("signature").is_none() || signature.is_some();
    Some((
        ProfilePropertyNbt {
            name,
            value,
            signature,
        },
        complete,
    ))
}

/// Decodes `UUIDUtil.CODEC` (`Util.fixedSize(INT_STREAM, 4)`) from NBT, keeping the first 4 words as partial on longer streams.
pub fn uuid_codec_nbt(tag: &Tag) -> Option<(u128, bool)> {
    use sunrise_core::nbt::numeric_int;
    let mut words = [0i32; 4];
    let mut len = 0;
    let mut push = |word: i32| {
        if let Some(slot) = words.get_mut(len) {
            *slot = word;
        }
        len += 1;
    };
    match tag {
        Tag::IntArray(values) => values.iter().for_each(|&n| push(n)),
        Tag::ByteArray(values) => values.iter().for_each(|&n| push(i32::from(n as i8))),
        Tag::LongArray(values) => values.iter().for_each(|&n| push(n as i32)),
        Tag::List(values) => {
            for value in values {
                push(numeric_int(value)?);
            }
        }
        // Any other tag: `NbtOps.getIntStream` error, no partial value.
        _ => return None,
    }
    (len >= 4).then(|| {
        let id = uuid_from_int_array(&words);
        (id, len == 4)
    })
}

/// One profile property as [`property_map_json`] reads it.
#[non_exhaustive]
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProfilePropertyJson {
    pub name: String,
    pub value: String,
    pub signature: Option<String>,
    /// The index of the list record it came from; `None` for the map form.
    pub record: Option<usize>,
}

/// Decoded JSON `ExtraCodecs.PROPERTY_MAP` properties in `PropertyMap` order plus DFU `complete` flag.
#[non_exhaustive]
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PropertyMapJson {
    pub properties: Vec<ProfilePropertyJson>,
    pub complete: bool,
}

/// Decodes `ExtraCodecs.PROPERTY_MAP` from JSON with DFU partial results (`None` when no partial value exists).
pub fn property_map_json(value: &JsonValue) -> Option<PropertyMapJson> {
    property_map_json_impl(value, true)
}

/// Decodes `ExtraCodecs.PROPERTY_MAP` from JSON without property count or length limits for in-memory text capture.
pub fn property_map_json_unbounded(value: &JsonValue) -> Option<PropertyMapJson> {
    property_map_json_impl(value, false)
}

fn property_map_json_impl(value: &JsonValue, limits: bool) -> Option<PropertyMapJson> {
    let mut out = PropertyMapJson {
        properties: Vec::new(),
        complete: true,
    };
    match value {
        // `unboundedMap(STRING, STRING.listOf())`, validated to 16 kept names.
        JsonValue::Object(map) => {
            let mut names = 0;
            for (name, values) in map {
                let Some(values) = values.as_array() else {
                    // `BaseMapCodec.decode` drops a name whose value is not a list.
                    out.complete = false;
                    continue;
                };
                names += 1;
                for value in values {
                    match value.as_str() {
                        Some(value) => out.properties.push(ProfilePropertyJson {
                            name: name.clone(),
                            value: value.to_owned(),
                            signature: None,
                            record: None,
                        }),
                        // `ListCodec` drops an element that is not a string.
                        None => out.complete = false,
                    }
                }
            }
            (!limits || names <= MAX_PROFILE_PROPERTIES).then_some(out)
        }
        // `PROPERTY.sizeLimitedListOf(16)`.
        JsonValue::Array(items) => {
            for (index, item) in items.iter().enumerate() {
                if limits && out.properties.len() == MAX_PROFILE_PROPERTIES {
                    break;
                }
                match property_json(item, limits) {
                    Some((mut property, complete)) => {
                        property.record = Some(index);
                        out.properties.push(property);
                        out.complete &= complete;
                    }
                    None => out.complete = false,
                }
            }
            if limits {
                out.complete &= items.len() <= MAX_PROFILE_PROPERTIES;
            }
            out.properties = group_by_key(out.properties, |p| p.name.as_str());
            Some(out)
        }
        // `JsonOps.getMap` and `getList` errors, no partial value.
        _ => None,
    }
}

/// Groups kept list properties by first-seen key while preserving within-key order and duplicates (`ImmutableListMultimap`).
fn group_by_key<T, K: ?Sized + Eq + Hash>(items: Vec<T>, key: impl Fn(&T) -> &K) -> Vec<T> {
    if items.len() <= 1 {
        return items;
    }
    let mut groups: Vec<Vec<usize>> = Vec::new();
    let mut slots: FxHashMap<&K, usize> = FxHashMap::default(); // LOOKUP: first-seen key index for grouping
    for (idx, item) in items.iter().enumerate() {
        let slot = *slots.entry(key(item)).or_insert_with(|| {
            let next = groups.len();
            groups.push(Vec::new());
            next
        });
        groups[slot].push(idx);
    }
    drop(slots);
    if groups.len() == items.len() {
        return items;
    }
    let mut slots: Vec<Option<T>> = items.into_iter().map(Some).collect();
    let mut out = Vec::with_capacity(slots.len());
    for group in groups {
        for idx in group {
            out.push(slots[idx].take().unwrap());
        }
    }
    out
}

/// Decodes one `ExtraCodecs.PROPERTY` JSON object and its `complete` flag.
fn property_json(value: &JsonValue, limits: bool) -> Option<(ProfilePropertyJson, bool)> {
    /// `Codec.sizeLimitedString(max)`, in UTF-16 units.
    fn text(
        record: &Map<String, JsonValue>,
        key: &str,
        max: usize,
        limits: bool,
    ) -> Option<String> {
        let text = record.get(key)?.as_str()?;
        if limits && text.encode_utf16().count() > max {
            return None;
        }
        Some(text.to_owned())
    }
    let record = value.as_object()?;
    let name = text(record, "name", MAX_PROPERTY_NAME_LENGTH, limits)?;
    let value = text(record, "value", MAX_PROPERTY_VALUE_LENGTH, limits)?;
    // Strict optional signature: JSON null is absent; any other invalid value leaves the property unsigned.
    let signature = record.get("signature").filter(|value| !value.is_null());
    let (signature, complete) = match signature {
        None => (None, true),
        Some(JsonValue::String(signature))
            if !limits || signature.encode_utf16().count() <= MAX_PROPERTY_SIGNATURE_LENGTH =>
        {
            (Some(signature.clone()), true)
        }
        Some(_) => (None, false),
    };
    Some((
        ProfilePropertyJson {
            name,
            value,
            signature,
            record: None,
        },
        complete,
    ))
}

/// Decodes `UUIDUtil.CODEC` (`Util.fixedSize(INT_STREAM, 4)`) from a JSON number array, keeping the first 4 words as partial on longer streams.
pub fn uuid_codec_json(value: &JsonValue) -> Option<(u128, bool)> {
    let items = value.as_array()?;
    let mut words = [0i32; 4];
    let mut len = 0;
    let mut push = |word: i32| {
        if let Some(slot) = words.get_mut(len) {
            *slot = word;
        }
        len += 1;
    };
    for item in items {
        push(json_int(item)?);
    }
    (len >= 4).then(|| {
        let id = uuid_from_int_array(&words);
        (id, len == 4)
    })
}

/// Reads a JSON number with truncation toward zero and 32-bit wrapping.
fn json_int(value: &JsonValue) -> Option<i32> {
    let JsonValue::Number(number) = value else {
        return None;
    };
    if let Some(value) = number.as_i64() {
        Some(value as i32)
    } else if let Some(value) = number.as_u64() {
        Some(value as i32)
    } else {
        decimal_int_value(&number.to_string())
    }
}

/// Gson `NumberLimits.parseBigDecimal(literal).intValue()`: discard fraction toward zero and wrap mod 2^32.
fn decimal_int_value(literal: &str) -> Option<i32> {
    if literal.len() > 10_000 {
        return None;
    }
    let (negative, rest) = literal
        .strip_prefix('-')
        .map_or((false, literal), |rest| (true, rest));
    let (mantissa, exponent) = match rest.split_once(['e', 'E']) {
        Some((mantissa, exponent)) => (mantissa, exponent.parse::<i32>().ok()?),
        None => (rest, 0),
    };
    let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    if (whole.is_empty() && fraction.is_empty())
        || !whole
            .bytes()
            .chain(fraction.bytes())
            .all(|byte| byte.is_ascii_digit())
    {
        return None;
    }
    let scale = i64::try_from(fraction.len())
        .ok()?
        .checked_sub(i64::from(exponent))?;
    if scale.unsigned_abs() >= 10_000 {
        return None;
    }
    let total_digits = whole.len() + fraction.len();
    let keep = total_digits.saturating_sub(scale.max(0) as usize);
    let mut low = whole
        .bytes()
        .chain(fraction.bytes())
        .take(keep)
        .fold(0u32, |acc, d| {
            acc.wrapping_mul(10).wrapping_add(u32::from(d - b'0'))
        });
    if scale < 0 {
        low = low.wrapping_mul(10u32.wrapping_pow(scale.unsigned_abs() as u32));
    }
    Some(if negative { low.wrapping_neg() } else { low } as i32)
}

/// Packs four big-endian 32-bit UUID words into a `u128`.
fn uuid_from_int_array(words: &[i32; 4]) -> u128 {
    words
        .iter()
        .fold(0u128, |id, &word| (id << 32) | u128::from(word as u32))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn nbt(snbt: &str) -> Tag {
        sunrise_core::nbt::parse_snbt(snbt).unwrap().0
    }

    fn nbt_properties(snbt: &str) -> Option<(Vec<(String, String, Option<String>)>, bool)> {
        let tag = nbt(snbt);
        let decoded = property_map_nbt(&tag)?;
        Some((
            decoded
                .properties
                .iter()
                .map(|p| {
                    (
                        p.name.to_string_lossy(),
                        p.value.to_string_lossy(),
                        p.signature.map(|s| s.to_string_lossy()),
                    )
                })
                .collect(),
            decoded.complete,
        ))
    }

    fn json_properties(value: &JsonValue) -> Option<(Vec<(String, String, Option<String>)>, bool)> {
        let decoded = property_map_json(value)?;
        Some((
            decoded
                .properties
                .into_iter()
                .map(|p| (p.name, p.value, p.signature))
                .collect(),
            decoded.complete,
        ))
    }

    fn property(
        name: &str,
        value: &str,
        signature: Option<&str>,
    ) -> (String, String, Option<String>) {
        (
            name.to_owned(),
            value.to_owned(),
            signature.map(str::to_owned),
        )
    }

    /// Verifies `ExtraCodecs.PROPERTY_MAP` rules agree between NBT and JSON inputs.
    #[test]
    fn property_map_decodes_the_same_rules_over_nbt_and_json() {
        // The list form keeps records with a signature.
        let listed = r#"[{name:"a",value:"1",signature:"s"},{name:"b",value:"2"}]"#;
        assert_eq!(
            nbt_properties(listed),
            Some((
                vec![property("a", "1", Some("s")), property("b", "2", None)],
                true
            ))
        );
        assert_eq!(
            json_properties(&json!([
                {"name": "a", "value": "1", "signature": "s"},
                {"name": "b", "value": "2"}
            ])),
            nbt_properties(listed)
        );

        // The map form is a string list per name, unsigned.
        let mapped = r#"{a:["1","2"],b:[]}"#;
        assert_eq!(
            nbt_properties(mapped),
            Some((
                vec![property("a", "1", None), property("a", "2", None)],
                true
            ))
        );
        assert_eq!(
            json_properties(&json!({"a": ["1", "2"], "b": []})),
            nbt_properties(mapped)
        );

        // Bad records or map values drop only the bad item and mark the result partial.
        let partial = r#"[{name:"a"},{name:"b",value:"2",signature:3}]"#;
        assert_eq!(
            nbt_properties(partial),
            Some((vec![property("b", "2", None)], false))
        );
        assert_eq!(
            json_properties(&json!([{"name": "a"}, {"name": "b", "value": "2", "signature": 3}])),
            nbt_properties(partial)
        );
        let partial_map = r#"{a:["1"],b:"x"}"#;
        assert_eq!(
            nbt_properties(partial_map),
            Some((vec![property("a", "1", None)], false))
        );
        assert_eq!(
            json_properties(&json!({"a": ["1"], "b": "x"})),
            nbt_properties(partial_map)
        );

        // A typed array with no elements is an empty list.
        assert_eq!(nbt_properties("[B;]"), Some((vec![], true)));
        assert_eq!(json_properties(&json!([])), nbt_properties("[B;]"));
        assert_eq!(nbt_properties("{a:[B;]}"), Some((vec![], true)));
        assert_eq!(
            json_properties(&json!({"a": []})),
            nbt_properties("{a:[B;]}")
        );
        // Non-empty typed arrays decode as lists of numbers, keeping no properties.
        assert_eq!(nbt_properties("[L;1]"), Some((vec![], false)));
        assert_eq!(json_properties(&json!([1])), nbt_properties("[L;1]"));

        // Neither a map nor a list has no partial value.
        assert_eq!(nbt_properties(r#""x""#), None);
        assert_eq!(json_properties(&json!("x")), None);
    }

    /// Verifies list-form `PROPERTY_MAP` groups kept records by first-seen key while preserving duplicates and limit order.
    #[test]
    fn property_map_list_groups_interleaved_records_in_property_map_order() {
        // Basic interleaved records group by first-seen key: a=1, b=2, a=3 -> a=1, a=3, b=2.
        let interleaved_nbt = r#"[{name:"a",value:"1"},{name:"b",value:"2"},{name:"a",value:"3"}]"#;
        let interleaved_json = json!([
            {"name": "a", "value": "1"},
            {"name": "b", "value": "2"},
            {"name": "a", "value": "3"}
        ]);
        let expected = Some((
            vec![
                property("a", "1", None),
                property("a", "3", None),
                property("b", "2", None),
            ],
            true,
        ));
        assert_eq!(nbt_properties(interleaved_nbt), expected);
        assert_eq!(json_properties(&interleaved_json), expected);
        let decoded_json = property_map_json(&interleaved_json).unwrap();
        let records: Vec<Option<usize>> =
            decoded_json.properties.iter().map(|p| p.record).collect();
        assert_eq!(records, vec![Some(0), Some(2), Some(1)]);

        // Identical duplicate records and signatures stay in within-key insertion order.
        let dup_nbt = r#"[{name:"a",value:"1",signature:"s1"},{name:"b",value:"2"},{name:"a",value:"1"},{name:"a",value:"1",signature:"s1"},{name:"b",value:"3"}]"#;
        let dup_json = json!([
            {"name": "a", "value": "1", "signature": "s1"},
            {"name": "b", "value": "2"},
            {"name": "a", "value": "1"},
            {"name": "a", "value": "1", "signature": "s1"},
            {"name": "b", "value": "3"}
        ]);
        let expected_dups = Some((
            vec![
                property("a", "1", Some("s1")),
                property("a", "1", None),
                property("a", "1", Some("s1")),
                property("b", "2", None),
                property("b", "3", None),
            ],
            true,
        ));
        assert_eq!(nbt_properties(dup_nbt), expected_dups);
        assert_eq!(json_properties(&dup_json), expected_dups);

        // Grouping happens after the 16-entry cap: a 16th kept record joins its key, a 17th is dropped.
        let mut kept_at_16_nbt = vec![
            r#"{name:"a",value:"0"}"#.to_owned(),
            r#"{name:"b",value:"1"}"#.to_owned(),
        ];
        let mut kept_at_16_json = vec![
            json!({"name": "a", "value": "0"}),
            json!({"name": "b", "value": "1"}),
        ];
        for i in 2..15 {
            kept_at_16_nbt.push(format!(r#"{{name:"p{i}",value:"x"}}"#));
            kept_at_16_json.push(json!({"name": format!("p{i}"), "value": "x"}));
        }
        kept_at_16_nbt.push(r#"{name:"a",value:"15"}"#.to_owned());
        kept_at_16_nbt.push(r#"{name:"b",value:"16"}"#.to_owned());
        kept_at_16_json.push(json!({"name": "a", "value": "15"}));
        kept_at_16_json.push(json!({"name": "b", "value": "16"}));
        let (kept_nbt, complete_nbt) =
            nbt_properties(&format!("[{}]", kept_at_16_nbt.join(","))).unwrap();
        let (kept_json, complete_json) =
            json_properties(&JsonValue::Array(kept_at_16_json.clone())).unwrap();
        assert!(!complete_nbt && !complete_json);
        assert_eq!(kept_nbt.len(), 16);
        assert_eq!(kept_nbt[0], property("a", "0", None));
        assert_eq!(kept_nbt[1], property("a", "15", None));
        assert_eq!(kept_nbt[2], property("b", "1", None));
        assert!(!kept_nbt.iter().any(|p| p == &property("b", "16", None)));
        assert_eq!(kept_json, kept_nbt);

        // An invalid earlier element does not consume a kept slot before grouping the 16 kept records.
        let mut bad_first_nbt = vec![r#"{name:"bad"}"#.to_owned()];
        bad_first_nbt.extend_from_slice(&kept_at_16_nbt[..16]);
        let mut bad_first_json = vec![json!({"name": "bad"})];
        bad_first_json.extend_from_slice(&kept_at_16_json[..16]);
        assert_eq!(
            nbt_properties(&format!("[{}]", bad_first_nbt.join(","))),
            Some((kept_nbt.clone(), false))
        );
        assert_eq!(
            json_properties(&JsonValue::Array(bad_first_json)),
            Some((kept_nbt, false))
        );

        // Unbounded JSON capture also groups interleaved records and keeps original record indices.
        let unbounded = property_map_json_unbounded(&JsonValue::Array(kept_at_16_json)).unwrap();
        assert!(unbounded.complete);
        assert_eq!(unbounded.properties.len(), 17);
        assert_eq!(
            (
                unbounded.properties[0].name.as_str(),
                unbounded.properties[0].value.as_str(),
                unbounded.properties[0].record
            ),
            ("a", "0", Some(0))
        );
        assert_eq!(
            (
                unbounded.properties[1].name.as_str(),
                unbounded.properties[1].value.as_str(),
                unbounded.properties[1].record
            ),
            ("a", "15", Some(15))
        );
        assert_eq!(
            (
                unbounded.properties[2].name.as_str(),
                unbounded.properties[2].value.as_str(),
                unbounded.properties[2].record
            ),
            ("b", "1", Some(1))
        );
        assert_eq!(
            (
                unbounded.properties[3].name.as_str(),
                unbounded.properties[3].value.as_str(),
                unbounded.properties[3].record
            ),
            ("b", "16", Some(16))
        );
    }

    /// Verifies `ExtraCodecs.PROPERTY_MAP`'s 16-property limit and `PROPERTY`'s UTF-16 length bounds.
    #[test]
    fn property_map_enforces_the_property_limit_and_lengths() {
        let records = |n: usize| -> Vec<String> {
            (0..n)
                .map(|i| format!(r#"{{name:"p{i}",value:"x"}}"#))
                .collect()
        };
        let names = |n: usize| -> Vec<String> { (0..n).map(|i| format!("p{i}:[]")).collect() };
        // Exactly 16 list records decode; a 17th marks the result partial and keeps the first 16.
        let sixteen = format!("[{}]", records(16).join(","));
        let (kept, complete) = nbt_properties(&sixteen).unwrap();
        assert_eq!(kept.len(), 16);
        assert!(complete);
        let seventeen = format!("[{}]", records(17).join(","));
        let (kept, complete) = nbt_properties(&seventeen).unwrap();
        assert_eq!(kept.len(), 16);
        assert_eq!(kept[15], property("p15", "x", None));
        assert!(!complete);
        // Exactly 16 map names decode; 17 is an error with no partial value.
        assert!(
            nbt_properties(&format!("{{{}}}", names(16).join(",")))
                .unwrap()
                .1
        );
        assert_eq!(
            nbt_properties(&format!("{{{}}}", names(17).join(","))),
            None
        );

        let json_sixteen: Vec<JsonValue> = (0..16)
            .map(|i| json!({"name": format!("p{i}"), "value": "x"}))
            .collect();
        assert_eq!(
            json_properties(&JsonValue::Array(json_sixteen.clone())),
            Some((kept_from_nbt(&sixteen), true))
        );
        let mut json_seventeen = json_sixteen;
        json_seventeen.push(json!({"name": "p16", "value": "x"}));
        let (kept, complete) = json_properties(&JsonValue::Array(json_seventeen)).unwrap();
        assert_eq!(kept.len(), 16);
        assert!(!complete);
        let json_names = |n: usize| {
            JsonValue::Object(
                (0..n)
                    .map(|i| (format!("p{i}"), json!([])))
                    .collect::<Map<_, _>>(),
            )
        };
        assert!(json_properties(&json_names(16)).unwrap().1);
        assert_eq!(json_properties(&json_names(17)), None);
        // `BaseMapCodec` drops bad entries before the 16-name check, keeping a partial result on 16 valid + 1 bad.
        let mut sixteen_plus_bad_nbt = names(16);
        sixteen_plus_bad_nbt.push(r#"bad:"x""#.into());
        let mut sixteen_plus_bad_json: Map<String, JsonValue> =
            (0..16).map(|i| (format!("p{i}"), json!([]))).collect();
        sixteen_plus_bad_json.insert("bad".into(), json!("x"));
        assert_eq!(
            nbt_properties(&format!("{{{}}}", sixteen_plus_bad_nbt.join(","))),
            Some((vec![], false))
        );
        assert_eq!(
            json_properties(&JsonValue::Object(sixteen_plus_bad_json)),
            Some((vec![], false))
        );

        // `PROPERTY` UTF-16 limits: over-long name/value drop the record; over-long signature leaves it unsigned.
        for (key, max, over_keeps_the_property) in [
            ("name", MAX_PROPERTY_NAME_LENGTH, false),
            ("value", MAX_PROPERTY_VALUE_LENGTH, false),
            ("signature", MAX_PROPERTY_SIGNATURE_LENGTH, true),
        ] {
            let at_limit = "a".repeat(max);
            let over = "a".repeat(max + 1);
            let record = |text: &str| match key {
                "name" => format!(r#"{{name:"{text}",value:"v",signature:"s"}}"#),
                "value" => format!(r#"{{name:"n",value:"{text}",signature:"s"}}"#),
                _ => format!(r#"{{name:"n",value:"v",signature:"{text}"}}"#),
            };
            let at_limit_expected = Some((
                vec![match key {
                    "name" => property(&at_limit, "v", Some("s")),
                    "value" => property("n", &at_limit, Some("s")),
                    _ => property("n", "v", Some(&at_limit)),
                }],
                true,
            ));
            let json_record = |text: &str| {
                let mut record = json!({"name": "n", "value": "v", "signature": "s"});
                record[key] = json!(text);
                record
            };
            let nbt_at_limit = nbt_properties(&format!("[{}]", record(&at_limit)));
            let json_at_limit = json_properties(&json!([json_record(&at_limit)]));
            assert_eq!(nbt_at_limit, at_limit_expected, "{key} at the limit");
            assert_eq!(json_at_limit, nbt_at_limit, "{key} at the limit");

            let over_expected = if over_keeps_the_property {
                Some((vec![property("n", "v", None)], false))
            } else {
                Some((vec![], false))
            };
            let nbt_over = nbt_properties(&format!("[{}]", record(&over)));
            let json_over = json_properties(&json!([json_record(&over)]));
            assert_eq!(nbt_over, over_expected, "{key} over the limit");
            assert_eq!(json_over, nbt_over, "{key} over the limit");
        }

        // The map form checks no string lengths.
        let long = "a".repeat(MAX_PROPERTY_VALUE_LENGTH + 1);
        assert_eq!(
            nbt_properties(&format!(r#"{{textures:["{long}"]}}"#)),
            Some((vec![property("textures", &long, None)], true))
        );
        assert_eq!(
            json_properties(&json!({"textures": [long.clone()]})),
            nbt_properties(&format!(r#"{{textures:["{long}"]}}"#))
        );
    }

    fn kept_from_nbt(snbt: &str) -> Vec<(String, String, Option<String>)> {
        nbt_properties(snbt).unwrap().0
    }

    /// Verifies a non-string `signature` drops only the signature and marks the result partial.
    #[test]
    fn a_bad_signature_leaves_the_property_unsigned() {
        let nbt = nbt_properties(r#"[{name:"a",value:"1",signature:1}]"#);
        assert_eq!(nbt, Some((vec![property("a", "1", None)], false)));
        assert_eq!(
            json_properties(&json!([{"name": "a", "value": "1", "signature": 1}])),
            nbt
        );
        // JSON null is an absent field, not an error.
        assert_eq!(
            json_properties(&json!([{"name": "a", "value": "1", "signature": null}])),
            Some((vec![property("a", "1", None)], true))
        );
        // Map values are unsigned and never carry a signature.
        assert_eq!(
            nbt_properties(r#"{a:["1"]}"#),
            Some((vec![property("a", "1", None)], true))
        );
        assert_eq!(
            json_properties(&json!({"a": ["1"]})),
            nbt_properties(r#"{a:["1"]}"#)
        );
    }

    /// Verifies `UUIDUtil.CODEC` reads 4-int streams over NBT and JSON with partial results on longer streams.
    #[test]
    fn uuid_codec_reads_a_four_int_stream_over_nbt_and_json() {
        let id = 0x0000_0001_0000_0002_0000_0003_0000_0004_u128;
        for snbt in [
            "[I;1,2,3,4]",
            "[B;1b,2b,3b,4b]",
            "[L;1L,2L,3L,4L]",
            "[1,2,3,4]",
        ] {
            assert_eq!(uuid_codec_nbt(&nbt(snbt)), Some((id, true)), "{snbt}");
        }
        assert_eq!(uuid_codec_json(&json!([1, 2, 3, 4])), Some((id, true)));
        // A shorter stream is an error with no partial value.
        for snbt in ["[I;1,2,3]", "[1,2,3]"] {
            assert_eq!(uuid_codec_nbt(&nbt(snbt)), None, "{snbt}");
        }
        assert_eq!(uuid_codec_json(&json!([1, 2, 3])), None);
        // A longer stream keeps its first four as the partial value.
        for snbt in ["[I;1,2,3,4,5]", "[1,2,3,4,5]"] {
            assert_eq!(uuid_codec_nbt(&nbt(snbt)), Some((id, false)), "{snbt}");
        }
        assert_eq!(uuid_codec_json(&json!([1, 2, 3, 4, 5])), Some((id, false)));
        // A non-number element breaks `getIntStream` without a partial value.
        assert_eq!(uuid_codec_nbt(&nbt(r#"[1,2,3,"4"]"#)), None);
        assert_eq!(uuid_codec_json(&json!([1, 2, 3, "4"])), None);
        // `UUIDUtil.CODEC` reads no string; that is `STRING_CODEC`.
        assert_eq!(
            uuid_codec_nbt(&nbt(r#""00000001-0000-0002-0000-000300000004""#)),
            None
        );
        assert_eq!(
            uuid_codec_json(&json!("00000001-0000-0002-0000-000300000004")),
            None
        );
    }

    /// Verifies `uuid_codec_json` matches Gson `LazilyParsedNumber.intValue()` wrapping instead of saturating.
    #[test]
    fn uuid_codec_json_wraps_overflowing_decimals_like_big_decimal_int_value() {
        let decode_words = |raw_json: &str| {
            let value: JsonValue = serde_json::from_str(raw_json).unwrap();
            let (id, complete) = uuid_codec_json(&value).unwrap();
            (
                [
                    (id >> 96) as i32,
                    (id >> 64) as i32,
                    (id >> 32) as i32,
                    id as i32,
                ],
                complete,
            )
        };
        // Overflowing decimals wrap mod 2^32 instead of saturating to i32::MAX.
        assert_eq!(
            decode_words("[4294967296.0, 2, 3, 4]"),
            ([0, 2, 3, 4], true)
        );
        assert_eq!(
            decode_words("[4294967297.5, -4294967296.0, -4294967297.5, 4294967295.9]"),
            ([1, 0, -1, -1], true)
        );
        // Negative and positive fractions truncate toward zero and wrap signed boundaries.
        assert_eq!(
            decode_words("[-1.9, -0.9, 1.9, -0.0]"),
            ([-1, 0, 1, 0], true)
        );
        assert_eq!(
            decode_words("[2147483648.0, -2147483648.5, -2147483649.5, 0.0]"),
            ([i32::MIN, i32::MIN, i32::MAX, 0], true)
        );
        // Scientific notation and >u64::MAX values follow exact base-10 mod 2^32.
        assert_eq!(
            decode_words("[4.294967296e9, 4.294967297e9, 1e-5, -1e-5]"),
            ([0, 1, 0, 0], true)
        );
        assert_eq!(
            decode_words("[1e20, -1e20, 1e23, 1e30]"),
            (
                [1_661_992_960, -1_661_992_960, -159_383_552, 1_073_741_824],
                true
            )
        );
        assert_eq!(
            decode_words("[1e31, 1e32, 1e100, 1e308]"),
            ([i32::MIN, 0, 0, 0], true)
        );
        // Exact integer extremes (u64::MAX, i64::MAX, i64::MIN, normal ints) keep low 32 bits.
        assert_eq!(
            decode_words("[18446744073709551615, 9223372036854775807, -9223372036854775808, -42]"),
            ([-1, -1, 0, -42], true)
        );
        // Direct decimal-literal helper handles arbitrary >u64::MAX precision and Gson scale limits.
        assert_eq!(decimal_int_value("18446744073709551616"), Some(0));
        assert_eq!(decimal_int_value("18446744073709551617"), Some(1));
        assert_eq!(decimal_int_value("-18446744073709551617"), Some(-1));
        assert_eq!(decimal_int_value("1.23456e+2"), Some(123));
        assert_eq!(decimal_int_value("1e10000"), None);
        assert_eq!(decimal_int_value("1.abc"), None);
    }
}
