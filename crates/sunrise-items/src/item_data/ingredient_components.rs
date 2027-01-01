//! Borrowed live component queries for decoded ingredient predicates.
use super::component_values::damage_resistant_equal;
use super::*;

/// Visit present component names without serializing or allocating.
pub fn visit_components(stack: &ItemStack, mut visit: impl FnMut(&str)) {
    for id in MODELLED {
        if stack.carries_component(None, id) {
            visit(id);
        }
    }
    for id in [
        "minecraft:item_name",
        "minecraft:rarity",
        "minecraft:tooltip_display",
    ] {
        if stack.carries_component(None, id) {
            visit(id);
        }
    }
    if let Some(data) = stack.data() {
        for (id, _) in data.preserved_components() {
            if !id.starts_with('!') && !MODELLED.contains(&id.as_str()) {
                visit(id);
            }
        }
    }
}

/// Whether a patch explicitly removed this component, without building a prefixed key.
pub fn removed(stack: &ItemStack, id: &str) -> bool {
    !stack.carries_component(None, id)
        && stack.data().is_some_and(|data| {
            data.preserved_components()
                .iter()
                .any(|(key, _)| key.strip_prefix('!') == Some(id))
        })
}

/// Equality in the decoded representation used by the shared component codecs.
/// Presence is checked by the caller, so empty decoded enchantment maps compare equal.
pub fn component_equal(id: &str, a: &ItemStack, b: &ItemStack) -> bool {
    match id {
        // WritableBookContent.CODEC defaults an omitted pages field to an empty list.
        // The retained raw patches can differ while the decoded contents are identical.
        "minecraft:writable_book_content" => {
            fn pages(s: &ItemStack) -> (&[String], &[Option<String>]) {
                s.data().map_or((&[], &[]), |data| {
                    (
                        data.writable_pages.as_slice(),
                        data.writable_filtered.as_slice(),
                    )
                })
            }
            pages(a) == pages(b)
        }
        "minecraft:waxed" | "minecraft:intangible_projectile" | "minecraft:glider" => {
            matches!(a.data().and_then(|d| d.other(id)), Some(Tag::Compound(_)))
                && matches!(b.data().and_then(|d| d.other(id)), Some(Tag::Compound(_)))
        }

        "minecraft:cat/sound_variant"
        | "minecraft:cat/variant"
        | "minecraft:chicken/variant"
        | "minecraft:wolf/sound_variant"
        | "minecraft:wolf/variant" => {
            let a = a.data().and_then(|d| d.other(id));
            let b = b.data().and_then(|d| d.other(id));
            match (a, b) {
                (Some(a), Some(b)) => {
                    match (
                        crate::properties::resolvable::identifier(a),
                        crate::properties::resolvable::identifier(b),
                    ) {
                        (Some(a), Some(b)) => a == b,
                        _ => false,
                    }
                }
                (None, None) => true,
                _ => false,
            }
        }

        "minecraft:container_loot" => {
            fn fields(stack: &ItemStack) -> Option<(&Tag, i64)> {
                stack
                    .data()
                    .and_then(|d| d.other("minecraft:container_loot"))
                    .and_then(|tag| container_loot_fields(tag).ok())
            }
            match (fields(a), fields(b)) {
                (Some((table_a, seed_a)), Some((table_b, seed_b))) => {
                    seed_a == seed_b && identifier_equal(Some(table_a), Some(table_b))
                }
                _ => false,
            }
        }

        "minecraft:tooltip_display" => tooltip_display_equal(a, b),
        "minecraft:lodestone_tracker" => lodestone_tracker_equal(
            a.data().and_then(|d| d.other(id)),
            b.data().and_then(|d| d.other(id)),
        ),
        "minecraft:recipes" => recipe_keys_equal(
            a.data().and_then(|d| d.other(id)),
            b.data().and_then(|d| d.other(id)),
        ),
        "minecraft:mob_visibility" => mob_visibility_equal(
            a.data().and_then(|d| d.other(id)),
            b.data().and_then(|d| d.other(id)),
        ),
        "minecraft:cooking_fuel" => super::cooking_fuel::equal(
            a.data().and_then(|d| d.other(id)),
            b.data().and_then(|d| d.other(id)),
        ),
        "minecraft:brewing_fuel" => super::brewing_fuel::equal(
            a.data().and_then(|d| d.other(id)),
            b.data().and_then(|d| d.other(id)),
        ),
        "minecraft:compostable" => {
            let a = a
                .data()
                .and_then(|d| d.other(id))
                .and_then(|t| compostable_layers(t).ok());
            let b = b
                .data()
                .and_then(|d| d.other(id))
                .and_then(|t| compostable_layers(t).ok());
            matches!((a,b),(Some(a),Some(b)) if a==b)
        }

        "minecraft:weapon" => {
            let weapon = |stack: &ItemStack| {
                stack
                    .data()
                    .and_then(|data| data.other(id))
                    .and_then(|tag| crate::properties::Weapon::from_tag(tag).ok())
            };
            match (weapon(a), weapon(b)) {
                (Some(a), Some(b)) => a == b,
                _ => false,
            }
        }
        "minecraft:attack_animation" => {
            use crate::properties::swing_animation::SwingAnimation;
            let animation = |stack: &ItemStack| {
                stack
                    .data()
                    .and_then(|data| data.other(id))
                    .and_then(SwingAnimation::decode)
            };
            animation(a).is_some_and(|expected| animation(b) == Some(expected))
        }
        "minecraft:attack_range" => {
            let decoded = |stack: &ItemStack| {
                stack
                    .data()
                    .and_then(|data| data.other(id))
                    .and_then(crate::properties::attack_range::decode)
            };
            match (decoded(a), decoded(b)) {
                (Some(a), Some(b)) => a == b,
                _ => false,
            }
        }
        // `Unit.CODEC` has a single value; the caller already checked effective presence.
        "minecraft:unbreakable" => true,
        "minecraft:damage" => a.damage == b.damage,
        "minecraft:map_id" => map_id(a) == map_id(b),
        "minecraft:repair_cost" => {
            a.data().map_or(0, |d| d.repair_cost) == b.data().map_or(0, |d| d.repair_cost)
        }
        "minecraft:dyed_color" => dyed_color(a).is_some_and(|color| Some(color) == dyed_color(b)),
        "minecraft:custom_model_data" => {
            match (
                a.data().and_then(|data| data.other(id)),
                b.data().and_then(|data| data.other(id)),
            ) {
                (Some(a), Some(b)) => custom_model_data::equal(a, b),
                _ => false,
            }
        }
        "minecraft:enchantments" => levels_equal(
            a.data().map_or(&[], |d| d.enchantments.as_slice()),
            b.data().map_or(&[], |d| d.enchantments.as_slice()),
        ),
        "minecraft:stored_enchantments" => levels_equal(
            a.data().map_or(&[], |d| d.stored_enchantments.as_slice()),
            b.data().map_or(&[], |d| d.stored_enchantments.as_slice()),
        ),
        "minecraft:enchantment_glint_override" => {
            a.data().and_then(|d| d.other(id)).and_then(component_bool)
                == b.data().and_then(|d| d.other(id)).and_then(component_bool)
        }
        "minecraft:food" => match (
            a.data().and_then(|d| d.other(id)).map(food_properties),
            b.data().and_then(|d| d.other(id)).map(food_properties),
        ) {
            (Some(Ok(a)), Some(Ok(b))) => a == b,
            _ => false,
        },
        "minecraft:custom_name" => {
            a.data().and_then(|d| d.custom_name.as_ref())
                == b.data().and_then(|d| d.custom_name.as_ref())
        }
        "minecraft:max_damage" | "minecraft:max_stack_size" => {
            a.data()
                .and_then(|d| d.other(id))
                .and_then(crate::properties::component_int)
                == b.data()
                    .and_then(|d| d.other(id))
                    .and_then(crate::properties::component_int)
        }
        // Enchantable.CODEC ignores other record fields and converts boxed numbers.
        "minecraft:enchantable" => {
            let value = |stack: &ItemStack| {
                stack
                    .data()
                    .and_then(|data| data.other(id))
                    .and_then(|tag| tag.get("value"))
                    .and_then(crate::properties::component_int)
                    .filter(|value| *value > 0)
            };
            value(a) == value(b)
        }
        "minecraft:potion_duration_scale" => {
            // `Float.equals` uses floatToIntBits: signed zeros differ, all NaNs agree.
            let bits = |stack: &ItemStack| {
                stack
                    .data()
                    .and_then(|data| data.other(id))
                    .and_then(crate::properties::component_float)
                    .map(|value| {
                        if value.is_nan() {
                            0x7fc0_0000
                        } else {
                            value.to_bits()
                        }
                    })
            };
            bits(a) == bits(b)
        }
        "minecraft:minimum_attack_charge" => {
            let bits = |stack: &ItemStack| {
                stack
                    .data()
                    .and_then(|data| data.other(id))
                    .and_then(crate::properties::component_float)
                    .map(f32::to_bits)
            };
            bits(a) == bits(b)
        }
        // `VillagerFood.equals`: only the decoded nutrition participates.
        "minecraft:villager_food" => {
            let nutrition = |stack: &ItemStack| {
                stack
                    .data()
                    .and_then(|data| data.other(id))
                    .and_then(|value| value.get("nutrition"))
                    .and_then(crate::properties::component_int)
                    .filter(|value| *value > 0)
            };
            nutrition(a) == nutrition(b)
        }
        "minecraft:block_entity_data" => block_entity_equal(
            a.data().and_then(|d| d.other(id)),
            b.data().and_then(|d| d.other(id)),
        ),
        "minecraft:custom_data" => match (
            a.data().and_then(|d| d.other(id)),
            b.data().and_then(|d| d.other(id)),
        ) {
            (Some(a @ Tag::Compound(_)), Some(b @ Tag::Compound(_))) => custom_data_equal(a, b),
            _ => false,
        },
        "minecraft:item_name" => item_name_equal(a, b),
        "minecraft:item_model" | "minecraft:tooltip_style" => identifier_equal(
            a.data().and_then(|d| d.other(id)),
            b.data().and_then(|d| d.other(id)),
        ),
        "minecraft:use_cooldown" => {
            fn fields(stack: &ItemStack) -> Option<(f32, Option<&Tag>)> {
                stack
                    .data()
                    .and_then(|d| d.other("minecraft:use_cooldown"))
                    .and_then(crate::cooldowns::UseCooldown::fields_from_tag)
            }
            match (fields(a), fields(b)) {
                (Some((a, ga)), Some((b, gb))) => {
                    a.to_bits() == b.to_bits()
                        && match (ga, gb) {
                            (None, None) => true,
                            (Some(a), Some(b)) => identifier_equal(Some(a), Some(b)),
                            _ => false,
                        }
                }
                _ => false,
            }
        }
        "minecraft:damage_resistant" => damage_resistant_equal(
            a.data().and_then(|d| d.other(id)),
            b.data().and_then(|d| d.other(id)),
        ),
        "minecraft:use_effects" => {
            match (
                a.data().and_then(|d| d.other(id)).map(use_effects),
                b.data().and_then(|d| d.other(id)).map(use_effects),
            ) {
                (Some(Ok(a)), Some(Ok(b))) => a == b,
                _ => false,
            }
        }
        "minecraft:consumable" => consumable_equal(
            a.data().and_then(|d| d.other(id)),
            b.data().and_then(|d| d.other(id)),
        ),
        "minecraft:attribute_modifiers" => attribute_modifiers_equal(
            a.data().and_then(|d| d.other(id)),
            b.data().and_then(|d| d.other(id)),
        ),
        "minecraft:tool" => tool_equal(
            a.data().and_then(|d| d.other(id)),
            b.data().and_then(|d| d.other(id)),
        ),
        "minecraft:base_color" => {
            a.data().and_then(|d| d.base_color.as_deref())
                == b.data().and_then(|d| d.base_color.as_deref())
        }
        "minecraft:note_block_sound" => identifier_equal(
            a.data().and_then(|d| d.other(id)),
            b.data().and_then(|d| d.other(id)),
        ),
        "minecraft:rarity" => rarity(a) == rarity(b),
        "minecraft:ominous_bottle_amplifier" => ominous_amplifier(a) == ominous_amplifier(b),
        // DyeColor.CODEC's canonical NbtOps value is its exact serialized name.
        // Live stacks retain these colors in `other`; borrow UTF-16 without palette scans.
        "minecraft:tropical_fish/base_color"
        | "minecraft:tropical_fish/pattern_color"
        | "minecraft:cushion/color"
        | "minecraft:dye"
        | "minecraft:wolf/collar"
        | "minecraft:cat/collar"
        | "minecraft:shulker/color"
        | "minecraft:sheep/color" => match (
            a.data().and_then(|d| d.other(id)),
            b.data().and_then(|d| d.other(id)),
        ) {
            (Some(Tag::String(a)), Some(Tag::String(b))) => a == b,
            _ => false,
        },
        _ => stored_component_equal(id, a, b),
    }
}

/// `MapId.CODEC`: compare the borrowed boxed-number value or the modelled id.
fn map_id(stack: &ItemStack) -> Option<i32> {
    let data = stack.data()?;
    match data.other("minecraft:map_id") {
        Some(value) => crate::properties::component_int(value),
        None => data.map_id,
    }
}

fn dyed_color(stack: &ItemStack) -> Option<i32> {
    let data = stack.data()?;
    match data.other("minecraft:dyed_color") {
        Some(raw) => sunrise_core::color::rgb_color_from_tag(raw),
        None => data.dyed_color,
    }
}

/// `Compostable.CODEC` / `ResolvableInt.CODEC`: required layers, either any Java
/// int or a resource key. References are keys, not registry lookups.
fn compostable_layers(value: &Tag) -> Result<crate::properties::resolvable::Int<'_>, &'static str> {
    if !matches!(value, Tag::Compound(_)) {
        return Err("Not a map");
    }
    let layers = value.get("layers").ok_or("Missing layers")?;
    crate::properties::resolvable::int(layers)
        .ok_or("layers: expected a number or resource location")
}

/// Validate without materializing a normalized payload.
pub fn validate_compostable(value: &Tag) -> Result<(), String> {
    compostable_layers(value).map(|_| ()).map_err(str::to_owned)
}

/// Normalize only the persistent codec fields; unknown record fields are ignored.
pub fn decoded_compostable(value: &Tag) -> Result<Tag, String> {
    let layers = compostable_layers(value).map_err(str::to_owned)?.to_tag();
    Ok(Tag::compound([("layers", layers)]))
}
/// `UseEffects.CODEC`: strict optional fields, ignored unknown fields and NbtOps numbers.
/// The float is returned as bits for Java record equality (including signed zero).
pub fn use_effects(value: &Tag) -> Result<(bool, bool, u32), &'static str> {
    if !matches!(value, Tag::Compound(_)) {
        return Err("Not a map");
    }
    let can_sprint = value
        .get("can_sprint")
        .filter(|v| !matches!(v, Tag::End))
        .map(component_bool)
        .unwrap_or(Some(false))
        .ok_or("can_sprint: Not a number")?;
    let interact_vibrations = value
        .get("interact_vibrations")
        .filter(|v| !matches!(v, Tag::End))
        .map(component_bool)
        .unwrap_or(Some(true))
        .ok_or("interact_vibrations: Not a number")?;
    let speed = value
        .get("speed_multiplier")
        .filter(|v| !matches!(v, Tag::End))
        .map(crate::properties::component_float)
        .unwrap_or(Some(0.2))
        .ok_or("speed_multiplier: Not a number")?;
    // DFU Codec.floatRange uses checkRange/Float.compareTo, not primitive `<`.
    // Thus -0.0 is below the lower bound, and NaN is above the upper bound.
    if speed.is_sign_negative() || !(0.0..=1.0).contains(&speed) {
        return Err("speed_multiplier: Value outside of range [0:1]");
    }
    Ok((can_sprint, interact_vibrations, speed.to_bits()))
}

/// Exact stored-value comparison, including the fields removed from `other` by decoding.
pub fn stored_component_equal(id: &str, a: &ItemStack, b: &ItemStack) -> bool {
    if id == "minecraft:damage" {
        return a.damage == b.damage;
    }
    if !MODELLED.contains(&id) {
        return a.data().and_then(|d| d.other(id)) == b.data().and_then(|d| d.other(id));
    }
    let raw_a = a.data().and_then(|data| {
        data.preserved_components()
            .iter()
            .find(|(key, _)| key == id)
            .map(|(_, value)| value)
    });
    let raw_b = b.data().and_then(|data| {
        data.preserved_components()
            .iter()
            .find(|(key, _)| key == id)
            .map(|(_, value)| value)
    });
    // Empty/malformed retained values are not interchangeable with a populated modelled field.
    if raw_a.is_some() || raw_b.is_some() {
        return raw_a == raw_b;
    }
    let empty = StackData::default();
    let a = a.data().unwrap_or(&empty);
    let b = b.data().unwrap_or(&empty);
    match id {
        "minecraft:potion_contents" => {
            a.potion == b.potion
                && a.potion_extra.len() == b.potion_extra.len()
                && a.potion_extra
                    .iter()
                    .all(|entry| b.potion_extra.contains(entry))
        }
        "minecraft:bundle_contents" => stacks_equal(&a.bundle_contents, &b.bundle_contents),
        "minecraft:charged_projectiles" => stacks_equal(&a.charged, &b.charged),
        "minecraft:container" => {
            a.container.len() == b.container.len()
                && a.container
                    .iter()
                    .zip(&b.container)
                    .all(|((slot, stack), (other, value))| slot == other && stack.matches(value))
        }
        "minecraft:trim" => a.trim == b.trim,
        "minecraft:fireworks" => a.fireworks == b.fireworks,
        "minecraft:firework_explosion" => a.firework_explosion == b.firework_explosion,
        "minecraft:map_id" => a.map_id == b.map_id,
        "minecraft:base_color" => a.base_color == b.base_color,
        "minecraft:dyed_color" => a.dyed_color == b.dyed_color,
        "minecraft:ominous_bottle_amplifier" => a.ominous_amplifier == b.ominous_amplifier,
        "minecraft:map_post_processing" => a.map_post_processing == b.map_post_processing,
        "minecraft:writable_book_content" => {
            (&a.writable_pages, &a.writable_filtered) == (&b.writable_pages, &b.writable_filtered)
        }
        "minecraft:written_book_content" => a.written == b.written,
        "minecraft:suspicious_stew_effects" => a.stew_effects == b.stew_effects,
        "minecraft:pot_decorations" => match (&a.pot_decorations, &b.pot_decorations) {
            (Some(a), Some(b)) => a.iter().zip(b.iter()).all(|(a, b)| match (a, b) {
                (Some(a), Some(b)) => a.matches(b),
                (None, None) => true,
                _ => false,
            }),
            (None, None) => true,
            _ => false,
        },
        "minecraft:banner_patterns" => a.banner_layers() == b.banner_layers(),
        "minecraft:consumable" => {
            a.consumable.as_ref().map(|value| &value.raw)
                == b.consumable.as_ref().map(|value| &value.raw)
        }
        "minecraft:kinetic_weapon" => {
            a.kinetic_weapon.as_ref().map(|value| value.raw())
                == b.kinetic_weapon.as_ref().map(|value| value.raw())
        }
        // These have shared decoders; keep this helper complete for direct users too.
        "minecraft:repair_cost" => a.repair_cost == b.repair_cost,
        "minecraft:enchantments" => levels_equal(&a.enchantments, &b.enchantments),
        "minecraft:stored_enchantments" => {
            levels_equal(&a.stored_enchantments, &b.stored_enchantments)
        }
        "minecraft:custom_name" => a.custom_name == b.custom_name,
        _ => unreachable!("every modelled component has a borrowed comparison"),
    }
}
fn stacks_equal(a: &[ItemStack], b: &[ItemStack]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(a, b)| a.matches(b))
}
fn java_is(value: &JavaString, text: &str) -> bool {
    value.0.iter().copied().eq(text.encode_utf16())
}
fn implicit_ominous_name(stack: &ItemStack) -> bool {
    stack
        .data()
        .is_some_and(|data| data.ominous_banner && data.other("minecraft:item_name").is_none())
}
fn is_ominous_name(tag: Option<&Tag>) -> bool {
    let Some(Tag::Compound(map)) = tag else {
        return false;
    };
    let mut translate = false;
    map.iter().all(|(key, value)| {
        if java_is(key, "translate") {
            translate = matches!(value, Tag::String(value) if java_is(value, "block.minecraft.ominous_banner"));
            translate
        } else if java_is(key, "type") {
            matches!(value, Tag::String(value) if java_is(value, "translatable"))
        } else if java_is(key, "extra") || java_is(key, "with") {
            matches!(value, Tag::List(values) if values.is_empty())
        } else { false }
    }) && translate
}
fn item_name_equal(a: &ItemStack, b: &ItemStack) -> bool {
    let a_name = a.data().and_then(|data| data.other("minecraft:item_name"));
    let b_name = b.data().and_then(|data| data.other("minecraft:item_name"));
    match (implicit_ominous_name(a), implicit_ominous_name(b)) {
        (true, true) => true,
        (true, false) => is_ominous_name(b_name),
        (false, true) => is_ominous_name(a_name),
        (false, false) => a_name.map(text_value) == b_name.map(text_value),
    }
}
fn rarity(stack: &ItemStack) -> Option<u8> {
    let data = stack.data()?;
    match data.other("minecraft:rarity") {
        Some(Tag::String(value)) => ["common", "uncommon", "rare", "epic"]
            .iter()
            .position(|text| java_is(value, text))
            .map(|index| index as u8),
        Some(_) => None,
        None => data.ominous_banner.then_some(1),
    }
}

/// `OminousBottleAmplifier.CODEC`: borrow the effective raw override or modelled value.
fn ominous_amplifier(stack: &ItemStack) -> Option<i32> {
    let data = stack.data()?;
    let value = match data.other("minecraft:ominous_bottle_amplifier") {
        Some(raw) => crate::properties::component_int(raw)?,
        None => i32::from(data.ominous_amplifier?),
    };
    (0..=4).contains(&value).then_some(value)
}
/// `Identifier.bySeparator`/`equals`: default namespaces, borrowing Java UTF-16.
fn identifier_equal(a: Option<&Tag>, b: Option<&Tag>) -> bool {
    let (Some(Tag::String(a)), Some(Tag::String(b))) = (a, b) else {
        return false;
    };
    fn units(value: &JavaString) -> impl Iterator<Item = u16> + '_ {
        let (prefix, path) = match value.0.iter().position(|unit| *unit == u16::from(b':')) {
            Some(0) => ("minecraft:", &value.0[1..]),
            None => ("minecraft:", value.0.as_slice()),
            Some(_) => ("", value.0.as_slice()),
        };
        prefix.encode_utf16().chain(path.iter().copied())
    }
    units(a).eq(units(b))
}

/// `MobVisibility.CODEC`: required holder set and inclusive boxed-float range.
/// Registry references are resolved against the load context, never a built-in whitelist.
pub fn decode_mob_visibility(
    value: &Tag,
    registry: &sunrise_game_data::registries::Registries,
) -> Result<Tag, String> {
    let parsed = MobVisibility::parse(value)
        .ok_or("Invalid mob_visibility fields or visibility outside [0;10]")?;
    let targets =
        super::component_values::holder_set(parsed.targets, "minecraft:entity_type", registry)?;
    Ok(Tag::compound([
        ("targeting_entity_types", targets),
        ("visibility", Tag::Float(parsed.visibility.to_bits())),
    ]))
}

struct MobVisibility<'a> {
    targets: &'a Tag,
    visibility: f32,
}

impl<'a> MobVisibility<'a> {
    /// Borrow live persistent storage, accepting compact singleton holder sets.
    fn parse(value: &'a Tag) -> Option<Self> {
        let Tag::Compound(_) = value else { return None };
        let targets = value.get("targeting_entity_types")?;
        let visibility = match value.get("visibility")? {
            Tag::Byte(v) => f32::from(*v),
            Tag::Short(v) => f32::from(*v),
            Tag::Int(v) => *v as f32,
            Tag::Long(v) => *v as f32,
            Tag::Float(v) => f32::from_bits(*v),
            Tag::Double(v) => f64::from_bits(*v) as f32,
            _ => return None,
        };
        // Float.compareTo distinguishes negative zero and orders NaN above 10.
        if !visibility.is_finite() || visibility.is_sign_negative() || visibility > 10.0 {
            return None;
        }
        Some(Self {
            targets,
            visibility,
        })
    }
}

fn mob_visibility_equal(a: Option<&Tag>, b: Option<&Tag>) -> bool {
    let (Some(a), Some(b)) = (
        a.and_then(MobVisibility::parse),
        b.and_then(MobVisibility::parse),
    ) else {
        return false;
    };
    if a.visibility.to_bits() != b.visibility.to_bits() {
        return false;
    }
    super::component_values::holder_set_equal(a.targets, b.targets)
}

/// `CustomData.equals`, not `matchedBy`: compounds are exact, lists are ordered,
/// and FloatTag/DoubleTag records use Java's NaN-canonicalizing floating equality.
fn custom_data_equal(a: &Tag, b: &Tag) -> bool {
    match (a, b) {
        (Tag::Float(a), Tag::Float(b)) => {
            a == b || (f32::from_bits(*a).is_nan() && f32::from_bits(*b).is_nan())
        }
        (Tag::Double(a), Tag::Double(b)) => {
            a == b || (f64::from_bits(*a).is_nan() && f64::from_bits(*b).is_nan())
        }
        (Tag::Compound(a), Tag::Compound(b)) => {
            a.len() == b.len()
                && a.iter().zip(b).all(|((key, value), (other_key, other))| {
                    key == other_key && custom_data_equal(value, other)
                })
        }
        (Tag::List(a), Tag::List(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(a, b)| custom_data_equal(a, b))
        }
        _ => a == b,
    }
}

fn block_entity_equal(a: Option<&Tag>, b: Option<&Tag>) -> bool {
    let (Some(Tag::Compound(a)), Some(Tag::Compound(b))) = (a, b) else {
        return a == b;
    };
    if a.len() != b.len() {
        return false;
    }
    a.iter().all(|(key, value)| {
        let Some(other) = b.get(key) else {
            return false;
        };
        if key.0.iter().copied().eq("id".encode_utf16()) {
            let (Tag::String(a), Tag::String(b)) = (value, other) else {
                return false;
            };
            let a_prefix = if a.0.contains(&u16::from(b':')) {
                ""
            } else {
                "minecraft:"
            };
            let b_prefix = if b.0.contains(&u16::from(b':')) {
                ""
            } else {
                "minecraft:"
            };
            a_prefix
                .encode_utf16()
                .chain(a.0.iter().copied())
                .eq(b_prefix.encode_utf16().chain(b.0.iter().copied()))
        } else {
            value == other
        }
    })
}

fn levels_equal(a: &[(Arc<str>, u32)], b: &[(Arc<str>, u32)]) -> bool {
    a.len() == b.len() && a.iter().all(|entry| b.contains(entry))
}
// Borrow the same plain-literal normalization as collapsed_text, without cloning a tag.
fn text_value(tag: &Tag) -> &Tag {
    let Tag::Compound(map) = tag else { return tag };
    let key_is = |key: &JavaString, value: &str| key.0.iter().copied().eq(value.encode_utf16());
    let Some((_, text @ Tag::String(_))) = map.iter().find(|(key, _)| key_is(key, "text")) else {
        return tag;
    };
    if map.iter().all(|(key, value)| {
        key_is(key, "text")
            || key_is(key, "type") && matches!(value, Tag::String(value) if key_is(value, "text"))
            || key_is(key, "extra") && matches!(value, Tag::List(values) if values.is_empty())
    }) {
        text
    } else {
        tag
    }
}

fn list_entries(value: &Tag) -> Option<&[Tag]> {
    match value {
        Tag::List(values) => Some(values),
        Tag::ByteArray(values) if values.is_empty() => Some(&[]),
        Tag::IntArray(values) if values.is_empty() => Some(&[]),
        Tag::LongArray(values) if values.is_empty() => Some(&[]),
        _ => None,
    }
}

fn opt_field<'a>(tag: &'a Tag, name: &str) -> Option<&'a Tag> {
    tag.get(name).filter(|value| !matches!(value, Tag::End))
}

fn float_bits(value: f32) -> u32 {
    if value.is_nan() {
        0x7fc0_0000
    } else {
        value.to_bits()
    }
}

fn double_bits(value: f64) -> u64 {
    if value.is_nan() {
        0x7ff8_0000_0000_0000
    } else {
        value.to_bits()
    }
}

fn component_double(value: &Tag) -> Option<f64> {
    Some(match value {
        Tag::Byte(v) => f64::from(*v),
        Tag::Short(v) => f64::from(*v),
        Tag::Int(v) => f64::from(*v),
        Tag::Long(v) => *v as f64,
        Tag::Float(v) => f64::from(f32::from_bits(*v)),
        Tag::Double(v) => f64::from_bits(*v),
        _ => return None,
    })
}

fn enum_index(tag: &Tag, allowed: &[&str]) -> Option<usize> {
    let Tag::String(value) = tag else {
        return None;
    };
    allowed.iter().position(|name| java_is(value, name))
}

#[derive(Clone, Copy)]
enum SoundSpec<'a> {
    DefaultEat,
    Registered(crate::properties::resolvable::Identifier<'a>),
    Direct {
        id: crate::properties::resolvable::Identifier<'a>,
        range: Option<u32>,
    },
}

impl<'a> SoundSpec<'a> {
    fn parse(tag: &'a Tag) -> Option<Self> {
        match tag {
            Tag::String(_) => crate::properties::resolvable::identifier(tag).map(Self::Registered),
            Tag::Compound(_) => {
                let id = crate::properties::resolvable::identifier(tag.get("sound_id")?)?;
                let range = match opt_field(tag, "range") {
                    None => None,
                    Some(v) => Some(float_bits(crate::properties::component_float(v)?)),
                };
                Some(Self::Direct { id, range })
            }
            _ => None,
        }
    }

    fn equal(self, other: Self) -> bool {
        match (self, other) {
            (Self::DefaultEat, Self::DefaultEat) => true,
            (Self::DefaultEat, Self::Registered(id)) | (Self::Registered(id), Self::DefaultEat) => {
                id.matches_str("minecraft:entity.generic.eat")
            }
            (Self::Registered(a), Self::Registered(b)) => a == b,
            (
                Self::Direct {
                    id: id_a,
                    range: range_a,
                },
                Self::Direct {
                    id: id_b,
                    range: range_b,
                },
            ) => id_a == id_b && range_a == range_b,
            _ => false,
        }
    }
}

fn mob_effect_instance_equal(a: &Tag, b: &Tag, with_id: bool, depth: usize) -> bool {
    if depth > 64 || !matches!(a, Tag::Compound(_)) || !matches!(b, Tag::Compound(_)) {
        return false;
    }
    if with_id {
        let Some(id_a) = a
            .get("id")
            .and_then(crate::properties::resolvable::identifier)
        else {
            return false;
        };
        let Some(id_b) = b
            .get("id")
            .and_then(crate::properties::resolvable::identifier)
        else {
            return false;
        };
        if id_a != id_b {
            return false;
        }
    }
    let fields = |tag: &Tag| -> Option<(u8, i32, bool, bool, bool)> {
        let amplifier = match opt_field(tag, "amplifier") {
            None => 0u8,
            Some(v) => crate::properties::component_int(v)? as u8,
        };
        let duration = match opt_field(tag, "duration") {
            None => 0i32,
            Some(v) => crate::properties::component_int(v)?,
        };
        let ambient = match opt_field(tag, "ambient") {
            None => false,
            Some(v) => component_bool(v)?,
        };
        let show_particles = match opt_field(tag, "show_particles") {
            None => true,
            Some(v) => component_bool(v)?,
        };
        let show_icon = match opt_field(tag, "show_icon") {
            None => show_particles,
            Some(v) => component_bool(v)?,
        };
        Some((amplifier, duration, ambient, show_particles, show_icon))
    };
    let (Some(fa), Some(fb)) = (fields(a), fields(b)) else {
        return false;
    };
    if fa != fb {
        return false;
    }
    match (opt_field(a, "hidden_effect"), opt_field(b, "hidden_effect")) {
        (None, None) => true,
        (Some(ha), Some(hb)) => mob_effect_instance_equal(ha, hb, false, depth + 1),
        _ => false,
    }
}

fn consume_effect_equal(a: &Tag, b: &Tag) -> bool {
    let (Tag::Compound(fields_a), Tag::Compound(fields_b)) = (a, b) else {
        return false;
    };
    let (Some(type_a), Some(type_b)) = (
        a.get("type")
            .and_then(crate::properties::resolvable::identifier),
        b.get("type")
            .and_then(crate::properties::resolvable::identifier),
    ) else {
        return false;
    };
    if type_a != type_b {
        return false;
    }
    if !type_a.is_minecraft() {
        let count = |fields: &Compound| {
            fields
                .iter()
                .filter(|(key, _)| !java_is(key, "type"))
                .count()
        };
        if count(fields_a) != count(fields_b) {
            return false;
        }
        return fields_a
            .iter()
            .filter(|(key, _)| !java_is(key, "type"))
            .all(|(key, value)| {
                fields_b
                    .get(key)
                    .is_some_and(|other| custom_data_equal(value, other))
            });
    }
    if type_a.matches_str("minecraft:clear_all_effects") {
        return true;
    }
    if type_a.matches_str("minecraft:apply_effects") {
        let parse_prob = |tag: &Tag| -> Option<u32> {
            let p = match opt_field(tag, "probability") {
                None => 1.0f32,
                Some(v) => crate::properties::component_float(v)?,
            };
            (!p.is_sign_negative() && (0.0..=1.0).contains(&p)).then(|| p.to_bits())
        };
        let (Some(pa), Some(pb)) = (parse_prob(a), parse_prob(b)) else {
            return false;
        };
        if pa != pb {
            return false;
        }
        let (Some(ea), Some(eb)) = (
            a.get("effects").and_then(list_entries),
            b.get("effects").and_then(list_entries),
        ) else {
            return false;
        };
        return ea.len() == eb.len()
            && ea
                .iter()
                .zip(eb)
                .all(|(ea, eb)| mob_effect_instance_equal(ea, eb, true, 0));
    }
    if type_a.matches_str("minecraft:remove_effects") {
        let (Some(ea), Some(eb)) = (a.get("effects"), b.get("effects")) else {
            return false;
        };
        return super::component_values::holder_set_equal(ea, eb);
    }
    if type_a.matches_str("minecraft:teleport_randomly") {
        let parse = |tag: &Tag| -> Option<(u32, bool)> {
            let diameter = match opt_field(tag, "diameter") {
                None => 16.0f32,
                Some(v) => crate::properties::component_float(v)?,
            };
            if !diameter.is_finite() || diameter <= 0.0 {
                return None;
            }
            let directional = match opt_field(tag, "directional_particles") {
                None => true,
                Some(v) => component_bool(v)?,
            };
            Some((diameter.to_bits(), directional))
        };
        return parse(a).is_some_and(|va| parse(b) == Some(va));
    }
    if type_a.matches_str("minecraft:play_sound") {
        let (Some(sa), Some(sb)) = (
            a.get("sound").and_then(SoundSpec::parse),
            b.get("sound").and_then(SoundSpec::parse),
        ) else {
            return false;
        };
        return sa.equal(sb);
    }
    false
}

fn consumable_equal(a: Option<&Tag>, b: Option<&Tag>) -> bool {
    const ANIMATIONS: &[&str] = &[
        "none",
        "eat",
        "drink",
        "block",
        "bow",
        "trident",
        "crossbow",
        "spyglass",
        "toot_horn",
        "brush",
        "bundle",
        "spear",
    ];
    struct Consumable<'a> {
        seconds: u32,
        animation: usize,
        sound: SoundSpec<'a>,
        particles: bool,
        effects: &'a [Tag],
    }
    fn parse(tag: &Tag) -> Option<Consumable<'_>> {
        if !matches!(tag, Tag::Compound(_)) {
            return None;
        }
        let seconds = match opt_field(tag, "consume_seconds") {
            None => 1.6f32,
            Some(v) => crate::properties::component_float(v)?,
        };
        if !seconds.is_finite() || seconds.is_sign_negative() {
            return None;
        }
        let animation = match opt_field(tag, "animation") {
            None => 1,
            Some(v) => enum_index(v, ANIMATIONS)?,
        };
        let sound = match opt_field(tag, "sound") {
            None => SoundSpec::DefaultEat,
            Some(v) => SoundSpec::parse(v)?,
        };
        let particles = match opt_field(tag, "has_consume_particles") {
            None => true,
            Some(v) => component_bool(v)?,
        };
        let effects = match opt_field(tag, "on_consume_effects") {
            None => &[],
            Some(v) => list_entries(v)?,
        };
        Some(Consumable {
            seconds: seconds.to_bits(),
            animation,
            sound,
            particles,
            effects,
        })
    }
    let (Some(a), Some(b)) = (a.and_then(parse), b.and_then(parse)) else {
        return false;
    };
    a.seconds == b.seconds
        && a.animation == b.animation
        && a.sound.equal(b.sound)
        && a.particles == b.particles
        && a.effects.len() == b.effects.len()
        && a.effects
            .iter()
            .zip(b.effects)
            .all(|(ea, eb)| consume_effect_equal(ea, eb))
}

fn attribute_modifiers_equal(a: Option<&Tag>, b: Option<&Tag>) -> bool {
    const OPERATIONS: &[&str] = &["add_value", "add_multiplied_base", "add_multiplied_total"];
    const SLOTS: &[&str] = &[
        "any", "mainhand", "offhand", "hand", "feet", "legs", "chest", "head", "armor", "body",
        "saddle",
    ];
    enum Display<'a> {
        Default,
        Hidden,
        Override(&'a Tag),
    }
    struct Entry<'a> {
        attribute: crate::properties::resolvable::Identifier<'a>,
        id: crate::properties::resolvable::Identifier<'a>,
        amount: u64,
        operation: usize,
        slot: usize,
        display: Display<'a>,
    }
    fn parse_entry(tag: &Tag) -> Option<Entry<'_>> {
        if !matches!(tag, Tag::Compound(_)) {
            return None;
        }
        let attribute = crate::properties::resolvable::identifier(tag.get("type")?)?;
        let id = crate::properties::resolvable::identifier(tag.get("id")?)?;
        let amount = double_bits(component_double(tag.get("amount")?)?);
        let operation = enum_index(tag.get("operation")?, OPERATIONS)?;
        let slot = match opt_field(tag, "slot") {
            None => 0,
            Some(v) => enum_index(v, SLOTS)?,
        };
        let display = match opt_field(tag, "display") {
            None => Display::Default,
            Some(display) => {
                if !matches!(display, Tag::Compound(_)) {
                    return None;
                }
                match enum_index(display.get("type")?, &["default", "hidden", "override"])? {
                    0 => Display::Default,
                    1 => Display::Hidden,
                    2 => Display::Override(display.get("value")?),
                    _ => unreachable!(),
                }
            }
        };
        Some(Entry {
            attribute,
            id,
            amount,
            operation,
            slot,
            display,
        })
    }
    let (Some(a), Some(b)) = (a.and_then(list_entries), b.and_then(list_entries)) else {
        return false;
    };
    a.len() == b.len()
        && a.iter().zip(b).all(|(ea, eb)| {
            let (Some(ea), Some(eb)) = (parse_entry(ea), parse_entry(eb)) else {
                return false;
            };
            ea.attribute == eb.attribute
                && ea.id == eb.id
                && ea.amount == eb.amount
                && ea.operation == eb.operation
                && ea.slot == eb.slot
                && match (ea.display, eb.display) {
                    (Display::Default, Display::Default) | (Display::Hidden, Display::Hidden) => {
                        true
                    }
                    (Display::Override(va), Display::Override(vb)) => {
                        text_value(va) == text_value(vb)
                    }
                    _ => false,
                }
        })
}

fn tool_equal(a: Option<&Tag>, b: Option<&Tag>) -> bool {
    struct Tool<'a> {
        rules: &'a [Tag],
        default_mining_speed: u32,
        damage_per_block: i32,
        can_destroy_blocks_in_creative: bool,
    }
    struct Rule<'a> {
        blocks: &'a Tag,
        speed: Option<u32>,
        correct_for_drops: Option<bool>,
    }
    fn parse_tool(tag: &Tag) -> Option<Tool<'_>> {
        if !matches!(tag, Tag::Compound(_)) {
            return None;
        }
        let rules = list_entries(tag.get("rules")?)?;
        let default_mining_speed = match opt_field(tag, "default_mining_speed") {
            None => 1.0f32,
            Some(v) => crate::properties::component_float(v)?,
        };
        let damage_per_block = match opt_field(tag, "damage_per_block") {
            None => 1i32,
            Some(v) => crate::properties::component_int(v)?,
        };
        if damage_per_block < 0 {
            return None;
        }
        let can_destroy_blocks_in_creative = match opt_field(tag, "can_destroy_blocks_in_creative")
        {
            None => true,
            Some(v) => component_bool(v)?,
        };
        Some(Tool {
            rules,
            default_mining_speed: float_bits(default_mining_speed),
            damage_per_block,
            can_destroy_blocks_in_creative,
        })
    }
    fn parse_rule(tag: &Tag) -> Option<Rule<'_>> {
        if !matches!(tag, Tag::Compound(_)) {
            return None;
        }
        let blocks = tag.get("blocks")?;
        let speed = match opt_field(tag, "speed") {
            None => None,
            Some(v) => {
                let s = crate::properties::component_float(v)?;
                if !s.is_finite() || s <= 0.0 {
                    return None;
                }
                Some(s.to_bits())
            }
        };
        let correct_for_drops = match opt_field(tag, "correct_for_drops") {
            None => None,
            Some(v) => Some(component_bool(v)?),
        };
        Some(Rule {
            blocks,
            speed,
            correct_for_drops,
        })
    }
    let (Some(a), Some(b)) = (a.and_then(parse_tool), b.and_then(parse_tool)) else {
        return false;
    };
    a.default_mining_speed == b.default_mining_speed
        && a.damage_per_block == b.damage_per_block
        && a.can_destroy_blocks_in_creative == b.can_destroy_blocks_in_creative
        && a.rules.len() == b.rules.len()
        && a.rules.iter().zip(b.rules).all(|(ra, rb)| {
            let (Some(ra), Some(rb)) = (parse_rule(ra), parse_rule(rb)) else {
                return false;
            };
            ra.speed == rb.speed
                && ra.correct_for_drops == rb.correct_for_drops
                && super::component_values::holder_set_equal(ra.blocks, rb.blocks)
        })
}

fn recipe_keys_equal(a: Option<&Tag>, b: Option<&Tag>) -> bool {
    let (Some(a), Some(b)) = (a.and_then(list_entries), b.and_then(list_entries)) else {
        return false;
    };
    a.len() == b.len()
        && a.iter()
            .zip(b)
            .all(|(a, b)| identifier_equal(Some(a), Some(b)))
}

/// Read the record without cloning its payload. Unknown record fields are ignored;
/// present malformed optional fields are errors, not their absent-field defaults.
pub fn lodestone_tracker(value: &Tag) -> Result<LodestoneTracker<'_>, &'static str> {
    // Avoid even a first-use allocation of Tag::get's thread-local UTF-16 key.
    fn field<'a>(value: &'a Tag, name: &str) -> Option<&'a Tag> {
        let Tag::Compound(fields) = value else {
            return None;
        };
        fields
            .iter()
            .find_map(|(key, value)| java_is(key, name).then_some(value))
    }
    if !matches!(value, Tag::Compound(_)) {
        return Err("Not a map");
    }
    let target = match field(value, "target") {
        None | Some(Tag::End) => None,
        Some(target @ Tag::Compound(_)) => {
            let dimension = field(target, "dimension").ok_or("Missing target dimension")?;
            if !matches!(dimension, Tag::String(_)) {
                return Err("Target dimension is not a string");
            }
            let pos = block_pos(field(target, "pos").ok_or("Missing target pos")?)?;
            Some((dimension, pos))
        }
        Some(_) => return Err("Target is not a map"),
    };
    let tracked = match field(value, "tracked") {
        None | Some(Tag::End) => true,
        Some(value) => sunrise_world::datafix::dynamic::as_bool_opt(Some(value))
            .ok_or("Tracked is not a number")?,
    };
    Ok(LodestoneTracker { target, tracked })
}

/// `BlockPos.CODEC`/`NbtOps.getIntStream`: exactly three boxed-number int values,
/// including all collection-tag forms, with no world-coordinate bounds.
fn block_pos(value: &Tag) -> Result<[i32; 3], &'static str> {
    fn three<T>(values: &[T]) -> Result<&[T; 3], &'static str> {
        values
            .try_into()
            .map_err(|_| "Input is not a list of 3 ints")
    }
    Ok(match value {
        Tag::IntArray(values) => *three(values)?,
        Tag::ByteArray(values) => three(values)?.map(|value| i32::from(value as i8)),
        Tag::LongArray(values) => three(values)?.map(|value| value as i32),
        Tag::List(values) => {
            let values = three(values)?;
            let mut pos = [0; 3];
            for (slot, value) in pos.iter_mut().zip(values) {
                *slot = sunrise_world::datafix::dynamic::as_number(value)
                    .ok_or("Pos contains a non-number")?
                    .int_value();
            }
            pos
        }
        _ => return Err("Pos is not a list"),
    })
}

fn lodestone_tracker_equal(a: Option<&Tag>, b: Option<&Tag>) -> bool {
    let (Some(a), Some(b)) = (a, b) else {
        return false;
    };
    let (Ok(a), Ok(b)) = (lodestone_tracker(a), lodestone_tracker(b)) else {
        return false;
    };
    a.tracked == b.tracked
        && match (a.target, b.target) {
            (None, None) => true,
            (Some((a, pos)), Some((b, other))) => {
                pos == other && identifier_equal(Some(a), Some(b))
            }
            _ => false,
        }
}

fn tooltip_display_equal(a: &ItemStack, b: &ItemStack) -> bool {
    use crate::properties::tooltip_display::TooltipDisplay;
    fn raw(stack: &ItemStack) -> Option<&Tag> {
        stack
            .data()
            .and_then(|data| data.other("minecraft:tooltip_display"))
    }
    match (raw(a), raw(b)) {
        (Some(a), Some(b)) => match (TooltipDisplay::parse(a), TooltipDisplay::parse(b)) {
            (Some(a), Some(b)) => a.equal(b),
            _ => false,
        },
        (Some(value), None) => {
            b.data().is_some_and(|data| data.ominous_banner)
                && TooltipDisplay::parse(value).is_some_and(|value| value.is_ominous())
        }
        (None, Some(value)) => {
            a.data().is_some_and(|data| data.ominous_banner)
                && TooltipDisplay::parse(value).is_some_and(|value| value.is_ominous())
        }
        (None, None) => {
            a.data().is_some_and(|data| data.ominous_banner)
                == b.data().is_some_and(|data| data.ominous_banner)
        }
    }
}

pub struct LodestoneTracker<'a> {
    pub target: Option<(&'a Tag, [i32; 3])>,
    pub tracked: bool,
}

/// Borrow `SeededContainerLoot.CODEC`'s record fields, ignoring unknown fields.
/// The caller validates/normalizes the required `Identifier.CODEC` string at load;
/// live comparisons use `identifier_equal` without allocating.
pub fn container_loot_fields(value: &Tag) -> Result<(&Tag, i64), &'static str> {
    if !matches!(value, Tag::Compound(_)) {
        return Err("Not a map");
    }
    let table = value.get("loot_table").ok_or("Missing loot_table")?;
    if !matches!(table, Tag::String(_)) {
        return Err("loot_table: Not a string");
    }
    let seed = match value.get("seed") {
        None | Some(Tag::End) => 0,
        Some(seed) => sunrise_world::datafix::dynamic::as_number(seed)
            .ok_or("seed: Not a number")?
            .long_value(),
    };
    Ok((table, seed))
}

#[cfg(test)]
mod tests {
    #[test]
    fn pet_variant_equality_borrows_normalized_registry_keys() {
        for component in [
            "minecraft:cat/sound_variant",
            "minecraft:cat/variant",
            "minecraft:wolf/sound_variant",
            "minecraft:wolf/variant",
        ] {
            let mut a = ItemStack::new("minecraft:stone", 1);
            let mut b = ItemStack::new("minecraft:stone", 1);
            a.data_mut()
                .set_other(component, Some(Tag::String("minecraft:classic".into())));
            for alias in ["classic", ":classic", "minecraft:classic"] {
                b.data_mut()
                    .set_other(component, Some(Tag::String(alias.into())));
                assert!(component_equal(component, &a, &b));
            }
            b.data_mut()
                .set_other(component, Some(Tag::String("example:classic".into())));
            assert!(!component_equal(component, &a, &b));
            a.data_mut()
                .set_other(component, Some(Tag::String("example:classic".into())));
            assert!(component_equal(component, &a, &b));
            a.data_mut()
                .set_other(component, Some(Tag::String("Classic".into())));
            b.data_mut()
                .set_other(component, Some(Tag::String("Classic".into())));
            assert!(!component_equal(component, &a, &b));
            b.data_mut().set_other(component, None);
            assert!(!component_equal(component, &a, &b));
        }
    }

    use super::*;
    #[test]
    fn decoded_component_equality_borrows_maps_and_plain_text() {
        let mut a = ItemStack::new("minecraft:stone", 1);
        let mut b = ItemStack::new("minecraft:stone", 1);
        a.data_mut().enchantments = vec![
            ("minecraft:sharpness".into(), 1),
            ("minecraft:unbreaking".into(), 2),
        ];
        b.data_mut().enchantments = vec![
            ("minecraft:unbreaking".into(), 2),
            ("minecraft:sharpness".into(), 1),
        ];
        assert!(component_equal("minecraft:enchantments", &a, &b));
        a.data_mut()
            .set_other("minecraft:item_name", Some(Tag::String("Named".into())));
        b.data_mut().set_other(
            "minecraft:item_name",
            Some(Tag::compound([("text", Tag::String("Named".into()))])),
        );
        assert!(component_equal("minecraft:item_name", &a, &b));
        b.data_mut().enchantments[0].1 = 3;
        assert!(!component_equal("minecraft:enchantments", &a, &b));
    }

    #[test]
    fn writable_book_equality_uses_decoded_pages() {
        let id = "minecraft:writable_book_content";
        let a = parse_stack(
            r#"{id:"minecraft:writable_book",count:1,components:{"minecraft:writable_book_content":{}}}"#,
        ).unwrap().unwrap();
        let b = parse_stack(
            r#"{id:"minecraft:writable_book",count:1,components:{"minecraft:writable_book_content":{pages:[]}}}"#,
        ).unwrap().unwrap();
        assert!(component_equal(id, &a, &b));
        assert!(!stored_component_equal(id, &a, &b));
        let mut written = b.clone();
        written.data_mut().writable_pages.push("A page".into());
        assert!(!component_equal(id, &a, &written));
    }

    /// Vanilla 26.3 `WritableBookContent` CODEC round-trip and equality match the witness recorded by `tools/test_writable_book_parity.py`.
    #[test]
    #[ignore = "run by tools/test_writable_book_parity.py"]
    fn writable_book_pages_keep_their_filtered_text() {
        #[derive(serde::Deserialize)]
        struct Witness {
            minecraft: String,
            codec_cases: Vec<CodecCase>,
            equality_cases: Vec<EqualityCase>,
        }
        #[derive(serde::Deserialize)]
        struct CodecCase {
            name: String,
            input_snbt: String,
            encoded_component_canon: String,
            raw_pages: Vec<String>,
            filtered_pages: Vec<Option<String>>,
            reloaded_equal: bool,
        }
        #[derive(serde::Deserialize)]
        struct EqualityCase {
            left: String,
            right: String,
            content_equal: bool,
            stack_equal: bool,
        }

        let witness_path = std::env::var_os("SUNRISE_WRITABLE_BOOK_WITNESS").unwrap_or_else(|| {
            panic!(
                "SUNRISE_WRITABLE_BOOK_WITNESS is unset; run tools/test_writable_book_parity.py, which records the witness"
            )
        });
        let witness_path = std::path::PathBuf::from(witness_path);
        let witness_path = if witness_path.is_dir() {
            witness_path.join("writable_book.json")
        } else {
            witness_path
        };
        let witness_raw = std::fs::read_to_string(&witness_path).unwrap_or_else(|e| {
            panic!(
                "failed to read witness {} (record via tools/test_writable_book_parity.py): {e}",
                witness_path.display()
            )
        });
        let witness: Witness = serde_json::from_str(&witness_raw).unwrap();
        assert_eq!(witness.minecraft, "26.3");
        let id = "minecraft:writable_book_content";
        let mut parsed = std::collections::HashMap::new();
        for case in &witness.codec_cases {
            let read = parse_stack(&case.input_snbt).unwrap().unwrap();
            let saved = component_snapshot(&read).unwrap();
            let saved_component = saved.get(id).unwrap();
            assert_eq!(
                canon_tag(saved_component),
                case.encoded_component_canon,
                "saved component mismatch for {}",
                case.name
            );
            let (_, reloaded) = decode_components(Some(&saved));
            let reloaded = reloaded.unwrap();
            assert_eq!(reloaded.writable_pages, case.raw_pages, "{}", case.name);
            let expected_filtered = if case.filtered_pages.iter().all(Option::is_none) {
                Vec::new()
            } else {
                case.filtered_pages.clone()
            };
            assert_eq!(
                reloaded.writable_filtered, expected_filtered,
                "{}",
                case.name
            );
            let mut rebuilt = ItemStack::new("minecraft:writable_book", 1);
            *rebuilt.data_mut() = *reloaded;
            assert_eq!(
                component_equal(id, &read, &rebuilt),
                case.reloaded_equal,
                "reloaded equality mismatch for {}",
                case.name
            );
            parsed.insert(case.name.clone(), read);
        }
        for pair in &witness.equality_cases {
            let left = &parsed[&pair.left];
            let right = &parsed[&pair.right];
            assert_eq!(
                component_equal(id, left, right),
                pair.content_equal,
                "component_equal({}, {})",
                pair.left,
                pair.right
            );
            assert_eq!(
                stored_component_equal(id, left, right),
                pair.content_equal,
                "stored_component_equal({}, {})",
                pair.left,
                pair.right
            );
            assert_eq!(
                left.same_item_same_components(right),
                pair.stack_equal,
                "same_item_same_components({}, {})",
                pair.left,
                pair.right
            );
        }
    }

    #[test]
    fn decoded_base_color_equality_uses_the_dedicated_field() {
        let mut a = ItemStack::new("minecraft:shield", 1);
        let mut b = ItemStack::new("minecraft:shield", 1);
        a.data_mut().base_color = Some("red".into());
        b.data_mut().base_color = Some("red".into());
        assert!(component_equal("minecraft:base_color", &a, &b));
        b.data_mut().base_color = Some("blue".into());
        assert!(!component_equal("minecraft:base_color", &a, &b));
        b.data_mut().base_color = None;
        assert!(!component_equal("minecraft:base_color", &a, &b));
    }

    #[test]
    fn intangible_projectile_equality_borrows_unit_maps() {
        let id = "minecraft:intangible_projectile";
        let mut a = ItemStack::new("minecraft:arrow", 1);
        let mut b = ItemStack::new("minecraft:arrow", 1);
        a.data_mut()
            .set_other(id, Some(Tag::Compound(Default::default())));
        b.data_mut()
            .set_other(id, Some(Tag::compound([("ignored", Tag::Int(42))])));
        assert!(component_equal(id, &a, &b));
        assert!(!stored_component_equal(id, &a, &b));
        b.data_mut().set_other(id, Some(Tag::Byte(1)));
        assert!(!component_equal(id, &a, &b));
        b.data_mut().set_other(id, None);
        assert!(!component_equal(id, &a, &b));
    }

    fn defaults_catalog(items_json: &str) -> crate::items::Items {
        static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let seq = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let root =
            std::env::temp_dir().join(format!("sunrise-gap-dd-{}-{seq}", std::process::id()));
        std::fs::create_dir_all(root.join("data/minecraft/loot_table")).unwrap();
        std::fs::write(root.join("items.json"), items_json).unwrap();
        let defaults = sunrise_world::item_defaults::read(&root).unwrap();
        let items =
            crate::items::Items::catalog(&root, &sunrise_world::loot::PackOverlay::NONE, &defaults)
                .unwrap();
        std::fs::remove_dir_all(root).unwrap();
        items
    }

    #[test]
    fn consumable_patch_drops_default_and_keeps_modified() {
        let items = defaults_catalog(
            r#"{
                "minecraft:dried_kelp": {
                    "minecraft:consumable": {"consume_seconds": 0.8},
                    "minecraft:attribute_modifiers": []
                },
                "minecraft:honey_bottle": {
                    "minecraft:consumable": {
                        "animation": "drink",
                        "consume_seconds": 2.0,
                        "has_consume_particles": false,
                        "on_consume_effects": [{"type": "minecraft:remove_effects", "effects": "minecraft:poison"}],
                        "sound": "minecraft:item.honey_bottle.drink"
                    }
                },
                "minecraft:chorus_fruit": {
                    "minecraft:consumable": {
                        "on_consume_effects": [{"type": "minecraft:teleport_randomly"}]
                    }
                }
            }"#,
        );
        for snbt in [
            r#"{id:"minecraft:dried_kelp",count:1,components:{"minecraft:consumable":{consume_seconds:0.8f}}}"#,
            r#"{id:"minecraft:dried_kelp",count:1,components:{"minecraft:consumable":{consume_seconds:0.8f,animation:"eat",sound:"entity.generic.eat",has_consume_particles:1b,on_consume_effects:[]}}}"#,
            r#"{id:"minecraft:honey_bottle",count:1,components:{"minecraft:consumable":{animation:"drink",consume_seconds:2.0f,has_consume_particles:0b,on_consume_effects:[{type:"remove_effects",effects:["poison"]}],sound:"item.honey_bottle.drink"}}}"#,
            r#"{id:"minecraft:chorus_fruit",count:1,components:{"minecraft:consumable":{consume_seconds:1.6f,on_consume_effects:[{type:"teleport_randomly",diameter:16.0f,directional_particles:1b}]}}}"#,
        ] {
            let stack = parse_stack(snbt).unwrap().unwrap();
            assert_eq!(
                encode_components(&stack, &items),
                None,
                "expected default consumable patch to be dropped for {snbt}"
            );
        }
        for snbt in [
            r#"{id:"minecraft:dried_kelp",count:1,components:{"minecraft:consumable":{consume_seconds:1.6f}}}"#,
            r#"{id:"minecraft:dried_kelp",count:1,components:{"minecraft:consumable":{consume_seconds:0.8f,has_consume_particles:0b}}}"#,
            r#"{id:"minecraft:dried_kelp",count:1,components:{"minecraft:consumable":{consume_seconds:0.8f,animation:"drink"}}}"#,
            r#"{id:"minecraft:dried_kelp",count:1,components:{"minecraft:consumable":{consume_seconds:0.8f,sound:{sound_id:"minecraft:entity.generic.eat"}}}}"#,
            r#"{id:"minecraft:honey_bottle",count:1,components:{"minecraft:consumable":{animation:"drink",consume_seconds:2.0f,has_consume_particles:0b,on_consume_effects:[{type:"minecraft:remove_effects",effects:"minecraft:wither"}],sound:"minecraft:item.honey_bottle.drink"}}}"#,
            r#"{id:"minecraft:chorus_fruit",count:1,components:{"minecraft:consumable":{on_consume_effects:[{type:"minecraft:teleport_randomly",diameter:8.0f}]}}}"#,
        ] {
            let stack = parse_stack(snbt).unwrap().unwrap();
            assert!(
                encode_components(&stack, &items).is_some(),
                "expected modified consumable patch to be kept for {snbt}"
            );
        }
    }

    #[test]
    fn attribute_modifiers_patch_drops_default_and_keeps_modified() {
        let items = defaults_catalog(
            r#"{
                "minecraft:dried_kelp": {
                    "minecraft:attribute_modifiers": []
                },
                "minecraft:diamond_sword": {
                    "minecraft:attribute_modifiers": [
                        {"type": "minecraft:attack_damage", "amount": 6.0, "id": "minecraft:base_attack_damage", "operation": "add_value", "slot": "mainhand"},
                        {"type": "minecraft:attack_speed", "amount": -2.4000000953674316, "id": "minecraft:base_attack_speed", "operation": "add_value", "slot": "mainhand"}
                    ]
                }
            }"#,
        );
        for snbt in [
            r#"{id:"minecraft:dried_kelp",count:1,components:{"minecraft:attribute_modifiers":[]}}"#,
            r#"{id:"minecraft:diamond_sword",count:1,components:{"minecraft:attribute_modifiers":[{type:"attack_damage",amount:6,id:"base_attack_damage",operation:"add_value",slot:"mainhand",display:{type:"default"}},{type:"minecraft:attack_speed",amount:-2.4f,id:"minecraft:base_attack_speed",operation:"add_value",slot:"mainhand"}]}}"#,
        ] {
            let stack = parse_stack(snbt).unwrap().unwrap();
            assert_eq!(
                encode_components(&stack, &items),
                None,
                "expected default attribute_modifiers patch to be dropped for {snbt}"
            );
        }
        for snbt in [
            r#"{id:"minecraft:diamond_sword",count:1,components:{"minecraft:attribute_modifiers":[{type:"minecraft:attack_damage",amount:7.0d,id:"minecraft:base_attack_damage",operation:"add_value",slot:"mainhand"},{type:"minecraft:attack_speed",amount:-2.4f,id:"minecraft:base_attack_speed",operation:"add_value",slot:"mainhand"}]}}"#,
            r#"{id:"minecraft:diamond_sword",count:1,components:{"minecraft:attribute_modifiers":[{type:"minecraft:attack_damage",amount:6.0d,id:"minecraft:base_attack_damage",operation:"add_value",slot:"mainhand"},{type:"minecraft:attack_speed",amount:-2.4d,id:"minecraft:base_attack_speed",operation:"add_value",slot:"mainhand"}]}}"#,
            r#"{id:"minecraft:diamond_sword",count:1,components:{"minecraft:attribute_modifiers":[{type:"minecraft:attack_speed",amount:-2.4f,id:"minecraft:base_attack_speed",operation:"add_value",slot:"mainhand"},{type:"minecraft:attack_damage",amount:6.0d,id:"minecraft:base_attack_damage",operation:"add_value",slot:"mainhand"}]}}"#,
            r#"{id:"minecraft:diamond_sword",count:1,components:{"minecraft:attribute_modifiers":[{type:"minecraft:attack_damage",amount:6.0d,id:"minecraft:base_attack_damage",operation:"add_value",slot:"any"},{type:"minecraft:attack_speed",amount:-2.4f,id:"minecraft:base_attack_speed",operation:"add_value",slot:"mainhand"}]}}"#,
            r#"{id:"minecraft:diamond_sword",count:1,components:{"minecraft:attribute_modifiers":[{type:"minecraft:attack_damage",amount:6.0d,id:"minecraft:base_attack_damage",operation:"add_value",slot:"mainhand",display:{type:"hidden"}},{type:"minecraft:attack_speed",amount:-2.4f,id:"minecraft:base_attack_speed",operation:"add_value",slot:"mainhand"}]}}"#,
        ] {
            let stack = parse_stack(snbt).unwrap().unwrap();
            assert!(
                encode_components(&stack, &items).is_some(),
                "expected modified attribute_modifiers patch to be kept for {snbt}"
            );
        }
    }

    #[test]
    fn tool_patch_drops_default_and_keeps_modified() {
        let items = defaults_catalog(
            r##"{
                "minecraft:diamond_pickaxe": {
                    "minecraft:tool": {
                        "rules": [
                            {"blocks": "#minecraft:incorrect_for_diamond_tool", "correct_for_drops": false},
                            {"blocks": "#minecraft:mineable/pickaxe", "correct_for_drops": true, "speed": 8.0}
                        ]
                    }
                },
                "minecraft:shears": {
                    "minecraft:tool": {
                        "rules": [
                            {"blocks": "minecraft:cobweb", "correct_for_drops": true, "speed": 15.0},
                            {"blocks": "#minecraft:shears_extreme_breaking_speed", "speed": 15.0},
                            {"blocks": "#minecraft:shears_major_breaking_speed", "speed": 5.0},
                            {"blocks": "#minecraft:shears_minor_breaking_speed", "speed": 2.0}
                        ]
                    }
                },
                "minecraft:diamond_sword": {
                    "minecraft:tool": {
                        "can_destroy_blocks_in_creative": false,
                        "damage_per_block": 2,
                        "rules": [
                            {"blocks": "minecraft:cobweb", "correct_for_drops": true, "speed": 15.0},
                            {"blocks": "#minecraft:sword_instantly_mines", "speed": 3.4028235e+38},
                            {"blocks": "#minecraft:sword_efficient", "speed": 1.5}
                        ]
                    }
                }
            }"##,
        );
        for snbt in [
            r##"{id:"minecraft:diamond_pickaxe",count:1,components:{"minecraft:tool":{rules:[{blocks:"#incorrect_for_diamond_tool",correct_for_drops:0b},{blocks:"#mineable/pickaxe",correct_for_drops:1b,speed:8.0f}],default_mining_speed:1.0f,damage_per_block:1,can_destroy_blocks_in_creative:1b}}}"##,
            r##"{id:"minecraft:shears",count:1,components:{"minecraft:tool":{rules:[{blocks:["cobweb"],correct_for_drops:1b,speed:15.0f},{blocks:"#minecraft:shears_extreme_breaking_speed",speed:15.0f},{blocks:"#shears_major_breaking_speed",speed:5.0f},{blocks:"#shears_minor_breaking_speed",speed:2.0f}]}}}"##,
            r##"{id:"minecraft:diamond_sword",count:1,components:{"minecraft:tool":{can_destroy_blocks_in_creative:0b,damage_per_block:2,rules:[{blocks:["minecraft:cobweb"],correct_for_drops:1b,speed:15.0f},{blocks:"#sword_instantly_mines",speed:3.4028235e38f},{blocks:"#minecraft:sword_efficient",speed:1.5f}]}}}"##,
        ] {
            let stack = parse_stack(snbt).unwrap().unwrap();
            assert_eq!(
                encode_components(&stack, &items),
                None,
                "expected default tool patch to be dropped for {snbt}"
            );
        }
        for snbt in [
            r##"{id:"minecraft:diamond_pickaxe",count:1,components:{"minecraft:tool":{rules:[{blocks:"#minecraft:incorrect_for_diamond_tool",correct_for_drops:0b},{blocks:"#minecraft:mineable/pickaxe",correct_for_drops:1b,speed:9.0f}]}}}"##,
            r##"{id:"minecraft:diamond_pickaxe",count:1,components:{"minecraft:tool":{rules:[{blocks:"#minecraft:mineable/pickaxe",correct_for_drops:1b,speed:8.0f},{blocks:"#minecraft:incorrect_for_diamond_tool",correct_for_drops:0b}]}}}"##,
            r##"{id:"minecraft:diamond_pickaxe",count:1,components:{"minecraft:tool":{rules:[{blocks:"#minecraft:incorrect_for_diamond_tool",correct_for_drops:0b},{blocks:"#minecraft:mineable/pickaxe",correct_for_drops:1b,speed:8.0f}],damage_per_block:2}}}"##,
            r##"{id:"minecraft:diamond_pickaxe",count:1,components:{"minecraft:tool":{rules:[{blocks:"#minecraft:incorrect_for_diamond_tool",correct_for_drops:0b},{blocks:"#minecraft:mineable/pickaxe",correct_for_drops:1b,speed:8.0f}],default_mining_speed:2.0f}}}"##,
            r##"{id:"minecraft:diamond_pickaxe",count:1,components:{"minecraft:tool":{rules:[{blocks:"#minecraft:incorrect_for_diamond_tool",correct_for_drops:0b},{blocks:"#minecraft:mineable/pickaxe",correct_for_drops:1b,speed:8.0f}],can_destroy_blocks_in_creative:0b}}}"##,
            r##"{id:"minecraft:shears",count:1,components:{"minecraft:tool":{rules:[{blocks:"minecraft:cobweb",correct_for_drops:1b,speed:10.0f}]}}}"##,
        ] {
            let stack = parse_stack(snbt).unwrap().unwrap();
            assert!(
                encode_components(&stack, &items).is_some(),
                "expected modified tool patch to be kept for {snbt}"
            );
        }
    }

    #[test]
    fn component_equal_for_consumable_attribute_modifiers_and_tool_predicates() {
        let eq = |id: &str, left: &str, right: &str| {
            let a = parse_stack(left).unwrap().unwrap();
            let b = parse_stack(right).unwrap().unwrap();
            component_equal(id, &a, &b)
        };
        assert!(eq(
            "minecraft:consumable",
            r#"{id:"minecraft:apple",count:1,components:{"minecraft:consumable":{on_consume_effects:[{type:"apply_effects",effects:[{id:"poison",show_particles:0b}]}]}}}"#,
            r#"{id:"minecraft:apple",count:1,components:{"minecraft:consumable":{consume_seconds:1.6f,on_consume_effects:[{type:"minecraft:apply_effects",probability:1.0f,effects:[{id:"minecraft:poison",amplifier:0b,duration:0,ambient:0b,show_particles:0b,show_icon:0b}]}]}}}"#,
        ));
        assert!(!eq(
            "minecraft:consumable",
            r#"{id:"minecraft:apple",count:1,components:{"minecraft:consumable":{on_consume_effects:[{type:"apply_effects",effects:[{id:"poison",show_particles:0b}]}]}}}"#,
            r#"{id:"minecraft:apple",count:1,components:{"minecraft:consumable":{on_consume_effects:[{type:"apply_effects",effects:[{id:"poison",show_particles:0b,show_icon:1b}]}]}}}"#,
        ));
        assert!(!eq(
            "minecraft:consumable",
            r#"{id:"minecraft:apple",count:1,components:{"minecraft:consumable":{on_consume_effects:[{type:"play_sound",sound:"minecraft:entity.generic.eat"}]}}}"#,
            r#"{id:"minecraft:apple",count:1,components:{"minecraft:consumable":{on_consume_effects:[{type:"play_sound",sound:{sound_id:"minecraft:entity.generic.eat"}}]}}}"#,
        ));
        assert!(!eq(
            "minecraft:consumable",
            r#"{id:"minecraft:apple",count:1,components:{"minecraft:consumable":{consume_seconds:-1.0f}}}"#,
            r#"{id:"minecraft:apple",count:1,components:{"minecraft:consumable":{consume_seconds:-1.0f}}}"#,
        ));
        assert!(eq(
            "minecraft:attribute_modifiers",
            r#"{id:"minecraft:stone",count:1,components:{"minecraft:attribute_modifiers":[{type:"armor",id:"bonus",amount:2,operation:"add_value",display:{type:"override",value:"Bonus"}}]}}"#,
            r#"{id:"minecraft:stone",count:1,components:{"minecraft:attribute_modifiers":[{type:"minecraft:armor",id:"minecraft:bonus",amount:2.0d,operation:"add_value",slot:"any",display:{type:"override",value:{text:"Bonus"}}}]}}"#,
        ));
        assert!(!eq(
            "minecraft:attribute_modifiers",
            r#"{id:"minecraft:stone",count:1,components:{"minecraft:attribute_modifiers":[{type:"armor",id:"bonus",amount:2.0d,operation:"add_value"}]}}"#,
            r#"{id:"minecraft:stone",count:1,components:{"minecraft:attribute_modifiers":[{type:"armor",id:"bonus",amount:2.0d,operation:"add_multiplied_base"}]}}"#,
        ));
        assert!(eq(
            "minecraft:tool",
            r#"{id:"minecraft:stick",count:1,components:{"minecraft:tool":{rules:[{blocks:"stone",speed:4}]}}}"#,
            r#"{id:"minecraft:stick",count:1,components:{"minecraft:tool":{rules:[{blocks:["minecraft:stone"],speed:4.0f}],default_mining_speed:1.0f,damage_per_block:1,can_destroy_blocks_in_creative:1b}}}"#,
        ));
        assert!(!eq(
            "minecraft:tool",
            r#"{id:"minecraft:stick",count:1,components:{"minecraft:tool":{rules:[{blocks:"stone",speed:0.0f}]}}}"#,
            r#"{id:"minecraft:stick",count:1,components:{"minecraft:tool":{rules:[{blocks:"stone",speed:0.0f}]}}}"#,
        ));
    }
}
