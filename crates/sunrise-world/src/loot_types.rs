//! Loot data file selection and the environment attribute value codec.
use crate::environment_attributes::{Attribute, Kind, Range};
use crate::loot::{
    kinds::{LootConditionKind, LootFunctionKind},
    number::int_value,
};
use serde_json::{Map, Number, Value};
use std::{collections::HashMap, io};
use sunrise_core::identifier::Identifier;

pub use super::roll_random::{InvalidBound, RollRandom};

/// Whether `id` (`minecraft:<name>`) is a vanilla `LootItemCondition` type.
pub fn is_vanilla_condition(id: &str) -> bool {
    LootConditionKind::from_id(id).is_some()
}

/// Whether `id` (`minecraft:<name>`) is a vanilla `LootItemFunction` type.
pub fn is_vanilla_function(id: &str) -> bool {
    LootFunctionKind::from_id(id).is_some()
}

fn invalid(path: &str, kind: &str, reason: impl std::fmt::Display) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("{path} (type {kind}): {reason}"),
    )
}

/// Select winning bytes before parsing, so an invalid loser never defeats a valid override.
pub(super) fn load_files(
    root: &std::path::Path,
    overlay: &super::PackOverlay<'_>,
    kind: &str,
    decode: impl Fn(&[u8]) -> serde_json::Result<Value>,
) -> io::Result<HashMap<String, Value>> {
    let mut files = HashMap::new();
    for namespace in crate::json_folder::namespaces(&root.join("data")) {
        let directory = root.join("data").join(&namespace).join(kind);
        let folder = match crate::json_folder::read(&directory) {
            Ok(folder) => folder,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        for file in &folder.files {
            if crate::json_folder::valid_resource_path(&namespace, &file.name) {
                files.insert(
                    format!("{namespace}:{}", file.name),
                    file.bytes().map(<[u8]>::to_vec),
                );
            }
        }
    }
    for (id, layers) in overlay.kind(kind) {
        files.insert(id.to_owned(), Ok(super::PackOverlay::top(layers).to_vec()));
    }
    let mut selected = HashMap::new();
    for (id, bytes) in files {
        let path = format!("{kind} {id} $");
        let bytes = bytes.map_err(|reason| invalid(&path, "<unreadable>", reason))?;
        let mut value = decode(&bytes).map_err(|reason| invalid(&path, "<undecodable>", reason))?;
        let admitted = if kind == "loot_table" {
            overlay.conditions.admit_loot_table(&mut value, &id)
        } else {
            overlay.conditions.allows_id(&value, kind, &id)
        };
        if admitted {
            selected.insert(id, value);
        }
    }
    Ok(selected)
}

/// A refused value: where it sits and why.
type Refusal = (String, String);
type Checked = Result<(), Refusal>;

const MAX_NESTING: usize = 128;
const BED_RULES: [&str; 3] = ["always", "when_dark", "never"];
const CATEGORIES: [&str; 8] = [
    "monster",
    "creature",
    "ambient",
    "axolotls",
    "underground_water_creature",
    "water_creature",
    "water_ambient",
    "misc",
];
const MOON_PHASES: [&str; 8] = [
    "full_moon",
    "waning_gibbous",
    "third_quarter",
    "waning_crescent",
    "new_moon",
    "waxing_crescent",
    "first_quarter",
    "waxing_gibbous",
];
const ACTIVITIES: [&str; 26] = [
    "core",
    "idle",
    "work",
    "play",
    "rest",
    "meet",
    "panic",
    "raid",
    "pre_raid",
    "hide",
    "fight",
    "celebrate",
    "admire_item",
    "avoid",
    "ride",
    "play_dead",
    "long_jump",
    "ram",
    "tongue",
    "swim",
    "lay_spawn",
    "sniff",
    "investigate",
    "roar",
    "emerge",
    "dig",
];

fn refuse(path: &str, reason: impl Into<String>) -> Checked {
    Err((path.to_owned(), reason.into()))
}

fn field_path(path: &str, name: &str) -> String {
    format!("{path}.{name}")
}

fn depth_of(path: &str) -> usize {
    path.matches(['.', '[']).count()
}

fn object<'v>(value: &'v Value, path: &str) -> Result<&'v Map<String, Value>, Refusal> {
    value
        .as_object()
        .ok_or_else(|| (path.to_owned(), "expected object".to_owned()))
}

fn optional<'v>(fields: &'v Map<String, Value>, name: &str) -> Option<&'v Value> {
    fields.get(name).filter(|value| !value.is_null())
}

fn required<'v>(
    fields: &'v Map<String, Value>,
    name: &str,
    path: &str,
) -> Result<&'v Value, Refusal> {
    optional(fields, name).ok_or_else(|| {
        (
            field_path(path, name),
            format!("missing required field {name}"),
        )
    })
}

fn number<'v>(value: &'v Value, path: &str) -> Result<&'v Number, Refusal> {
    value
        .as_number()
        .ok_or_else(|| (path.to_owned(), "expected number".to_owned()))
}

fn boolean(value: &Value, path: &str) -> Checked {
    if value.is_boolean() {
        Ok(())
    } else {
        refuse(path, "expected boolean")
    }
}

fn identifier(value: &Value, path: &str) -> Checked {
    if value
        .as_str()
        .is_some_and(|id| Identifier::parse(id).is_ok())
    {
        Ok(())
    } else {
        refuse(path, "expected resource identifier")
    }
}

fn one_of(value: &Value, names: &[&str], path: &str) -> Checked {
    if value.as_str().is_some_and(|text| names.contains(&text)) {
        Ok(())
    } else {
        refuse(path, format!("expected one of {}", names.join(", ")))
    }
}

fn registry_name(value: &Value, names: &[&str], path: &str) -> Checked {
    let known = value.as_str().is_some_and(|text| {
        Identifier::parse(text)
            .is_ok_and(|id| id.namespace() == "minecraft" && names.contains(&id.path()))
    });
    if known {
        Ok(())
    } else {
        refuse(path, "unknown registry value")
    }
}

fn int_in(value: &Value, min: i64, max: i64, path: &str) -> Checked {
    if value
        .as_number()
        .map(int_value)
        .is_some_and(|n| n >= min && n <= max)
    {
        Ok(())
    } else {
        refuse(path, format!("expected integer value in {min}..={max}"))
    }
}

fn non_negative(value: &Value, path: &str) -> Checked {
    int_in(value, 0, i64::from(i32::MAX), path)
}

fn float_in(value: &Value, min: f64, max: f64, path: &str) -> Checked {
    let held = value.as_number().is_some_and(|n| {
        let n = n.as_f64().unwrap_or(if n.to_string().starts_with('-') {
            f64::NEG_INFINITY
        } else {
            f64::INFINITY
        }) as f32;
        n.total_cmp(&(min as f32)).is_ge() && n.total_cmp(&(max as f32)).is_le()
    });
    if held {
        Ok(())
    } else {
        refuse(path, format!("expected float in {min}..={max}"))
    }
}

fn hex_color(value: &Value, digits: usize, path: &str) -> Checked {
    let held = value
        .as_str()
        .and_then(|text| text.strip_prefix('#'))
        .is_some_and(|text| text.len() == digits && text.bytes().all(|b| b.is_ascii_hexdigit()));
    if held {
        Ok(())
    } else {
        refuse(path, format!("expected #{digits}-digit hexadecimal color"))
    }
}

fn first_success(path: &str, alternatives: &[&dyn Fn() -> Checked]) -> Checked {
    let mut deepest: Option<Refusal> = None;
    for alternative in alternatives {
        match alternative() {
            Ok(()) => return Ok(()),
            Err(failure) => {
                if deepest
                    .as_ref()
                    .is_none_or(|kept| depth_of(&failure.0) > depth_of(&kept.0))
                {
                    deepest = Some(failure);
                }
            }
        }
    }
    Err(deepest.unwrap_or_else(|| (path.to_owned(), "no accepted codec alternative".to_owned())))
}

fn list<'v>(value: &'v Value, min: usize, max: usize, path: &str) -> Result<&'v [Value], Refusal> {
    value
        .as_array()
        .filter(|values| values.len() >= min && values.len() <= max)
        .map(Vec::as_slice)
        .ok_or_else(|| {
            (
                path.to_owned(),
                format!("expected list with {min}..={max} elements"),
            )
        })
}

fn components(value: &Value, len: usize, path: &str) -> Checked {
    let values = list(value, len, len, path)?;
    values
        .iter()
        .enumerate()
        .try_for_each(|(i, value)| number(value, &format!("{path}[{i}]")).map(|_| ()))
}

fn rgb(value: &Value, path: &str) -> Checked {
    first_success(
        path,
        &[&|| number(value, path).map(|_| ()), &|| {
            components(value, 3, path)
        }],
    )
}

fn argb(value: &Value, path: &str) -> Checked {
    first_success(
        path,
        &[&|| number(value, path).map(|_| ()), &|| {
            components(value, 4, path)
        }],
    )
}

fn ordered_ints(fields: &Map<String, Value>, min: &str, max: &str, path: &str) -> Checked {
    if let (Some(low), Some(high)) = (
        fields.get(min).and_then(Value::as_number),
        fields.get(max).and_then(Value::as_number),
    ) && int_value(low) > int_value(high)
    {
        return refuse(path, "bounds are out of order");
    }
    Ok(())
}

fn count_bounds(value: &Value, path: &str) -> Checked {
    let fields = object(value, path)?;
    for name in ["min_inclusive", "max_inclusive"] {
        number(required(fields, name, path)?, &field_path(path, name))?;
    }
    ordered_ints(fields, "min_inclusive", "max_inclusive", path)
}

fn weighted_total(values: &[Value]) -> Option<i32> {
    values.iter().try_fold(0_i32, |sum, value| {
        let weight = int_value(value["weight"].as_number()?) as i32;
        (weight >= 0).then(|| sum.checked_add(weight)).flatten()
    })
}

fn count(value: &Value, path: &str, depth: usize) -> Checked {
    if depth > MAX_NESTING {
        return refuse(path, "nesting is too deep");
    }
    if value.is_number() {
        return Ok(());
    }
    let tag = value.get("type").and_then(Value::as_str);
    let unknown = || {
        refuse(
            path,
            format!("unknown or missing type: {}", tag.unwrap_or("<missing>")),
        )
    };
    let Some(kind) = tag
        .and_then(|tag| Identifier::parse(tag).ok())
        .filter(|id| id.namespace() == "minecraft")
    else {
        return unknown();
    };
    let fields = object(value, path)?;
    let number_field =
        |name: &str| number(required(fields, name, path)?, &field_path(path, name)).map(|_| ());
    match kind.path() {
        "constant" => number_field("value"),
        "uniform" | "biased_to_bottom" | "very_biased_to_bottom" => count_bounds(value, path),
        "clamped" => {
            count_bounds(value, path)?;
            let source = field_path(path, "source");
            count(required(fields, "source", path)?, &source, depth + 1)
        }
        "clamped_normal" => {
            count_bounds(value, path)?;
            number_field("mean")?;
            number_field("deviation")
        }
        "weighted_list" => {
            let distribution = field_path(path, "distribution");
            let entries = list(
                required(fields, "distribution", path)?,
                1,
                usize::MAX,
                &distribution,
            )?;
            for (i, entry) in entries.iter().enumerate() {
                let entry_path = format!("{distribution}[{i}]");
                let entry_fields = object(entry, &entry_path)?;
                let data = field_path(&entry_path, "data");
                count(
                    required(entry_fields, "data", &entry_path)?,
                    &data,
                    depth + 1,
                )?;
                let weight = field_path(&entry_path, "weight");
                non_negative(required(entry_fields, "weight", &entry_path)?, &weight)?;
            }
            if weighted_total(entries).is_some_and(|sum| sum > 0) {
                Ok(())
            } else {
                refuse(
                    &distribution,
                    "distribution weight total must be in 1..=2147483647",
                )
            }
        }
        "trapezoid" => {
            for name in ["min", "max", "plateau"] {
                number_field(name)?;
            }
            ordered_ints(fields, "min", "max", path)?;
            let int = |name: &str| fields.get(name).and_then(Value::as_number).map(int_value);
            if let (Some(min), Some(max), Some(plateau)) = (int("min"), int("max"), int("plateau"))
                && plateau > i64::from((max as i32).wrapping_sub(min as i32))
            {
                return refuse(path, "plateau exceeds integer interval");
            }
            Ok(())
        }
        _ => unknown(),
    }
}

fn sound(value: &Value, path: &str) -> Checked {
    first_success(
        path,
        &[&|| identifier(value, path), &|| {
            let fields = object(value, path)?;
            identifier(
                required(fields, "sound_id", path)?,
                &field_path(path, "sound_id"),
            )
        }],
    )
}

fn bed(value: &Value, path: &str) -> Checked {
    let fields = object(value, path)?;
    for name in ["can_sleep", "can_set_spawn"] {
        one_of(
            required(fields, name, path)?,
            &BED_RULES,
            &field_path(path, name),
        )?;
    }
    for name in ["destroy_on_use", "destroy_on_leave"] {
        if let Some(flag) = optional(fields, name) {
            boolean(flag, &field_path(path, name))?;
        }
    }
    if let Some(message) = optional(fields, "error_message") {
        text(message, &field_path(path, "error_message"))?;
    }
    Ok(())
}

fn text(value: &Value, path: &str) -> Checked {
    crate::item_defaults::validate_text(value).map_err(|reason| (path.to_owned(), reason))
}

fn particle(value: &Value, path: &str) -> Checked {
    if crate::particle_options::ParticleOptions::parse(value).is_some() {
        Ok(())
    } else {
        refuse(path, "expected persistent particle")
    }
}

fn music_entry(value: &Value, path: &str) -> Checked {
    let fields = object(value, path)?;
    sound(required(fields, "sound", path)?, &field_path(path, "sound"))?;
    for name in ["min_delay", "max_delay"] {
        non_negative(required(fields, name, path)?, &field_path(path, name))?;
    }
    if let Some(flag) = optional(fields, "replace_current_music") {
        boolean(flag, &field_path(path, "replace_current_music"))?;
    }
    Ok(())
}

fn music(value: &Value, path: &str) -> Checked {
    let fields = object(value, path)?;
    for name in ["default", "creative", "underwater"] {
        if let Some(entry) = optional(fields, name) {
            music_entry(entry, &field_path(path, name))?;
        }
    }
    Ok(())
}

fn addition(value: &Value, path: &str) -> Checked {
    let fields = object(value, path)?;
    sound(required(fields, "sound", path)?, &field_path(path, "sound"))?;
    number(
        required(fields, "tick_chance", path)?,
        &field_path(path, "tick_chance"),
    )
    .map(|_| ())
}

fn sounds(value: &Value, path: &str) -> Checked {
    let fields = object(value, path)?;
    if let Some(looped) = optional(fields, "loop") {
        sound(looped, &field_path(path, "loop"))?;
    }
    if let Some(mood) = optional(fields, "mood") {
        let mood_path = field_path(path, "mood");
        let mood_fields = object(mood, &mood_path)?;
        sound(
            required(mood_fields, "sound", &mood_path)?,
            &field_path(&mood_path, "sound"),
        )?;
        for name in ["tick_delay", "block_search_extent", "offset"] {
            number(
                required(mood_fields, name, &mood_path)?,
                &field_path(&mood_path, name),
            )?;
        }
    }
    if let Some(additions) = optional(fields, "additions") {
        let additions_path = field_path(path, "additions");
        first_success(
            &additions_path,
            &[
                &|| {
                    list(additions, 0, usize::MAX, &additions_path)?
                        .iter()
                        .enumerate()
                        .try_for_each(|(i, entry)| {
                            addition(entry, &format!("{additions_path}[{i}]"))
                        })
                },
                &|| addition(additions, &additions_path),
            ],
        )?;
    }
    Ok(())
}

fn spawn_entry(value: &Value, path: &str) -> Checked {
    let fields = object(value, path)?;
    identifier(required(fields, "type", path)?, &field_path(path, "type"))?;
    count(
        required(fields, "count", path)?,
        &field_path(path, "count"),
        0,
    )?;
    non_negative(
        required(fields, "weight", path)?,
        &field_path(path, "weight"),
    )
}

fn spawns(value: &Value, path: &str) -> Checked {
    let fields = object(value, path)?;
    let by_category_path = field_path(path, "spawns_by_category");
    let by_category = object(
        required(fields, "spawns_by_category", path)?,
        &by_category_path,
    )?;
    for (category, entries) in by_category {
        let category_path = field_path(&by_category_path, category);
        if !CATEGORIES.contains(&category.as_str()) {
            return refuse(&by_category_path, format!("unknown map key {category}"));
        }
        let Some(entries) = entries.as_array() else {
            return refuse(&category_path, "expected weighted list");
        };
        let mut sum = 0_i32;
        for (i, entry) in entries.iter().enumerate() {
            if spawn_entry(entry, &format!("{category_path}[{i}]")).is_ok() {
                let weight = entry["weight"].as_number().map_or(0, int_value) as i32;
                let Some(total) = sum.checked_add(weight) else {
                    return refuse(&category_path, "distribution weight exceeds 2147483647");
                };
                sum = total;
            }
        }
    }
    let costs_path = field_path(path, "spawn_costs");
    for (id, cost) in object(required(fields, "spawn_costs", path)?, &costs_path)? {
        let cost_path = field_path(&costs_path, id);
        if Identifier::parse(id).is_err() {
            return refuse(&costs_path, format!("invalid identifier key {id}"));
        }
        let cost_fields = object(cost, &cost_path)?;
        for name in ["energy_budget", "charge"] {
            number(
                required(cost_fields, name, &cost_path)?,
                &field_path(&cost_path, name),
            )?;
        }
    }
    Ok(())
}

fn other(attribute: &Attribute, value: &Value, path: &str) -> Checked {
    match attribute.id {
        "visual/moon_phase" => one_of(value, &MOON_PHASES, path),
        "visual/default_dripstone_particle" => particle(value, path),
        "visual/ambient_particles" => list(value, 0, usize::MAX, path)?
            .iter()
            .enumerate()
            .try_for_each(|(i, entry)| {
                let entry_path = format!("{path}[{i}]");
                let fields = object(entry, &entry_path)?;
                particle(
                    required(fields, "particle", &entry_path)?,
                    &field_path(&entry_path, "particle"),
                )?;
                float_in(
                    required(fields, "probability", &entry_path)?,
                    0.0,
                    1.0,
                    &field_path(&entry_path, "probability"),
                )
            }),
        "audio/background_music" => music(value, path),
        "audio/ambient_sounds" => sounds(value, path),
        "gameplay/bed_rule" | "gameplay/straw_bed_rule" => bed(value, path),
        "gameplay/eyeblossom_open" => first_success(
            path,
            &[&|| boolean(value, path), &|| {
                one_of(value, &["true", "false", "default"], path)
            }],
        ),
        "gameplay/natural_mob_spawns" => spawns(value, path),
        "gameplay/villager_activity" | "gameplay/baby_villager_activity" => {
            registry_name(value, &ACTIVITIES, path)
        }
        id => refuse(path, format!("missing value codec for {id}")),
    }
}

/// The persistent value codec of the environment-check predicate and of environment attribute maps.
pub(crate) fn validate_environment_value(attribute: &Attribute, value: &Value) -> io::Result<()> {
    let path = "value";
    match attribute.kind {
        Kind::Boolean => boolean(value, path),
        Kind::Float | Kind::AngleDegrees => match attribute.range {
            Range::Any => number(value, path).map(|_| ()),
            Range::Float(min, max) => float_in(value, f64::from(min), f64::from(max), path),
        },
        Kind::RgbColor => {
            first_success(path, &[&|| hex_color(value, 6, path), &|| rgb(value, path)])
        }
        Kind::ArgbColor => first_success(
            path,
            &[&|| hex_color(value, 8, path), &|| argb(value, path)],
        ),
        Kind::AmbientParticles | Kind::Other => other(attribute, value, path),
    }
    .map_err(|(path, reason)| invalid(&path, attribute.id, reason))
}
