// Included in entity_nbt.rs to retain its private scope.
/// Saved data carried by `ConversionType.convertCommon` outside the modelled
/// mob fields. The converted entity has its own identity and type-specific data;
/// only its command tags are inherited from the old entity's raw compound.
pub fn conversion_tags(raw: Option<&Tag>) -> Option<Tag> {
    let Tag::List(tags) = raw?.get("Tags")? else {
        return None;
    };
    (!tags.is_empty()).then(|| Tag::compound([("Tags", Tag::List(tags.clone()))]))
}

fn string(s: &str) -> Tag {
    Tag::String(s.into())
}

/// Entity type ID (`id`).
pub fn kind(tag: &Tag) -> Option<String> {
    sunrise_game_data::identifier::normalize_id(&text(tag.get("id"))?)
}
pub fn position(tag: &Tag) -> Option<Vec3> {
    read_doubles::<3>(tag.get("Pos")).map(|p| Vec3::new(p[0], p[1], p[2]))
}
pub fn uuid(tag: &Tag) -> Option<[i32; 4]> {
    uuid_from_tag(tag.get("UUID"))
}
/// `UUIDUtil.CODEC` through `NbtOps.getIntStream`: a 4-element numeric array or
/// list (`Entity.load` ignores quoted UUID strings and keeps the constructor UUID).
pub fn entity_uuid(tag: &Tag) -> Option<[i32; 4]> {
    uuid_value(tag.get("UUID")?)
}
/// [`entity_uuid`] for the `UUID` value itself.
pub fn uuid_value(value: &Tag) -> Option<[i32; 4]> {
    let (id, true) = sunrise_world::profile_codec::uuid_codec_nbt(value)? else {
        return None;
    };
    Some([
        (id >> 96) as i32,
        (id >> 64) as i32,
        (id >> 32) as i32,
        id as i32,
    ])
}
pub fn motion(tag: &Tag) -> Vec3 {
    read_doubles::<3>(tag.get("Motion")).map_or(Vec3::ZERO, |m| Vec3::new(m[0], m[1], m[2]))
}
/// A saved Motion as `Entity.load` takes it: a component faster than 10 blocks
/// a tick loads as 0.
pub fn loaded_motion(tag: &Tag) -> Vec3 {
    clamp_loaded_motion(motion(tag))
}
/// `Entity.load`'s motion clamp: a component faster than 10 blocks a tick is 0.
pub fn clamp_loaded_motion(m: Vec3) -> Vec3 {
    let clamp = |v: f64| if v.abs() > 10.0 { 0.0 } else { v };
    Vec3::new(clamp(m.x), clamp(m.y), clamp(m.z))
}
/// `Entity.load`'s coordinate clamp before the box is rebuilt.
pub fn clamp_loaded_position(p: Vec3) -> Vec3 {
    Vec3::new(
        p.x.clamp(-30_000_512.0, 30_000_512.0),
        p.y.clamp(-20_000_000.0, 20_000_000.0),
        p.z.clamp(-30_000_512.0, 30_000_512.0),
    )
}
pub fn rotation(tag: &Tag) -> [f32; 2] {
    read_doubles::<2>(tag.get("Rotation")).map_or([0.0; 2], |r| [r[0] as f32, r[1] as f32])
}
/// `Entity.load`: the initial rotation on a new entity, before its subtype reads NBT.
pub fn loaded_rotation(tag: &Tag) -> [f32; 2] {
    clamp_loaded_rotation(rotation(tag))
}
/// `Entity.load`'s rotation clamp: a non-finite angle is 0, yaw wraps at 360, pitch stays within 90.
pub fn clamp_loaded_rotation(rotation: [f32; 2]) -> [f32; 2] {
    let [yaw, pitch] = rotation.map(|angle| {
        if angle.is_finite() {
            angle % 360.0
        } else {
            0.0
        }
    });
    [yaw, pitch.clamp(-90.0, 90.0)]
}
/// `TagValueInput.getBooleanOr`: a numeric tag's byteValue is nonzero, with a false default.
pub fn flag(tag: &Tag, key: &str) -> bool {
    flag_or(tag, key, false)
}
/// `getBooleanOr(key, default)`: any numeric tag's nonzero test, else `default`.
pub fn flag_or(tag: &Tag, key: &str, default: bool) -> bool {
    flag_value(tag.get(key), default)
}
/// [`flag_or`] for the value itself; NBT floats floor before int narrowing and the final byte keeps the low bits.
pub fn flag_value(value: Option<&Tag>, default: bool) -> bool {
    value
        .and_then(int_value)
        .map_or(default, |value| value as i8 != 0)
}
/// `Entity.load`: `input.getShortOr("Fire", 0)` via vanilla's numeric tag short conversion.
pub fn fire_ticks_from_nbt(tag: &Tag) -> i32 {
    short_value(tag.get("Fire"), 0)
}
/// `getShortOr(key, default)` for the value itself, through vanilla's numeric tag short conversion.
pub fn short_value(value: Option<&Tag>, default: i32) -> i32 {
    value
        .and_then(int_value)
        .map_or(default, |v| i32::from(v as i16))
}

/// `Entity.saveWithoutId`: write the movement flags and the flags retained
/// from `Entity.load` as booleans. Only OnGround and Invulnerable write false.
pub fn write_saved_flags(tag: &mut Tag, on_ground: bool, no_gravity: bool) {
    let invulnerable = flag(tag, "Invulnerable");
    let optional = [
        ("NoGravity", no_gravity),
        ("CustomNameVisible", flag(tag, "CustomNameVisible")),
        ("Silent", flag(tag, "Silent")),
        ("Glowing", flag(tag, "Glowing")),
        ("HasVisualFire", flag(tag, "HasVisualFire")),
    ];
    let Tag::Compound(map) = tag else {
        return;
    };
    map.insert("OnGround".into(), Tag::Byte(i8::from(on_ground)));
    map.insert("Invulnerable".into(), Tag::Byte(i8::from(invulnerable)));
    for (key, value) in optional {
        let key = key.into();
        if value {
            map.insert(key, Tag::Byte(1));
        } else {
            map.remove(&key);
        }
    }
}
