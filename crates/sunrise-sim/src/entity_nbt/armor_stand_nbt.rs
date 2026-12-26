use super::{
    Base, Compound, EntityTagWriter, Tag, flag, float, floats, loaded_motion, name_text, number,
    position, put_live_attributes, rotation, string, text,
};
use crate::entities::ArmorStand;

/// ArmorStand.addAdditionalSaveData with LivingEntity's `equipment`.
pub fn armor_stand_to_nbt(
    a: &ArmorStand,
    uuid: [i32; 4],
    raw: Option<&Tag>,
    items: &crate::items::Items,
) -> Tag {
    armor_stand_tag(a, uuid, raw, items, true)
}

pub fn armor_stand_tag(
    a: &ArmorStand,
    uuid: [i32; 4],
    raw: Option<&Tag>,
    items: &crate::items::Items,
    include_id: bool,
) -> Tag {
    let base = Base {
        id: "minecraft:armor_stand",
        uuid,
        position: a.core.position,
        motion: a.core.velocity,
        rotation: [a.yaw, a.pitch],
        on_ground: a.ground.on_ground,
        fall_distance: a.enchantment_fall_distance,
    };
    let mut out = EntityTagWriter::new(raw);
    out.saved
        .insert("Fire".into(), Tag::Short(a.fire_ticks as i16));
    out.saved.insert("Air".into(), Tag::Short(a.air as i16));
    for (key, value) in [
        ("NoGravity", a.no_gravity),
        ("CustomNameVisible", a.name_visible),
    ] {
        if value {
            out.saved.insert(key.into(), Tag::Byte(1));
        } else {
            out.saved.remove(&key.into());
        }
    }
    // A name from the save keeps its own shape unless it changed.
    if let Some(name) = &a.custom_name
        && !out
            .saved
            .get(&"CustomName".into())
            .is_some_and(|t| name_text(t) == *name)
    {
        out.saved.insert(
            "CustomName".into(),
            crate::scoreboard::json_to_tag(&name.component()),
        );
    }
    out.remove(&"NoAI".into());
    out.remove(&"PersistenceRequired".into());
    base.write(&mut out, include_id);

    // LivingEntity.addAdditionalSaveData.
    out.insert("Health".into(), Tag::Float(a.health.to_bits()));
    out.insert("HurtTime".into(), Tag::Short(a.hurt_time as i16));
    out.insert("DeathTime".into(), Tag::Short(a.death_time));
    out.retain_or("AbsorptionAmount", || Tag::Float(0));
    out.insert(
        "current_impulse_context_reset_grace_time".into(),
        Tag::Int(a.impulse_grace),
    );
    out.retain("current_explosion_impact_pos");
    out.retain_or("attributes", || Tag::List(Vec::new()));
    // `removeFrost`'s first-tick movement_speed, over a saved list without it.
    if a.speed_instance
        && let Some(Tag::List(list)) = out.fields.get_mut(&"attributes".into())
        && !list
            .iter()
            .any(|t| text(t.get("id")).as_deref() == Some(SPEED_ATTRIBUTE))
    {
        list.push(Tag::compound([
            ("id", string(SPEED_ATTRIBUTE)),
            ("base", Tag::Double(0.7f64.to_bits())),
        ]));
    }
    put_live_attributes(&mut out.fields, &a.live);
    out.retain("active_effects");
    out.insert("FallFlying".into(), Tag::Byte(i8::from(a.fall_flying)));
    out.retain("sleeping_pos");
    out.retain_or("Brain", || {
        Tag::compound([("memories", Tag::Compound(Compound::new()))])
    });
    out.retain("last_hurt_by_player");
    out.retain("last_hurt_by_player_memory_time");
    out.retain("last_hurt_by_mob");
    out.retain("ticks_since_last_hurt_by_mob");
    if let Some(equipment) = a.equipment.write(items) {
        out.insert("equipment".into(), equipment);
    } else {
        out.remove(&"equipment".into());
    }
    out.retain("locator_bar_icon");

    // ArmorStand.addAdditionalSaveData.
    out.insert("Invisible".into(), Tag::Byte(i8::from(a.invisible)));
    out.insert("Small".into(), Tag::Byte(i8::from(a.small)));
    out.insert("ShowArms".into(), Tag::Byte(i8::from(a.show_arms)));
    out.insert("DisabledSlots".into(), Tag::Int(a.disabled_slots));
    out.insert("NoBasePlate".into(), Tag::Byte(i8::from(a.no_base_plate)));
    if a.marker {
        out.insert("Marker".into(), Tag::Byte(1));
    } else {
        out.remove(&"Marker".into());
    }
    // ArmorStand.addAdditionalSaveData: the `Pose` parts that are not default.
    let pose: Vec<(&str, Tag)> = ArmorStand::POSE_KEYS
        .into_iter()
        .zip(a.pose)
        .zip(ArmorStand::DEFAULT_POSE)
        .filter(|((_, rotation), default)| rotation != default)
        .map(|((key, rotation), _)| (key, floats(&rotation)))
        .collect();
    out.insert("Pose".into(), Tag::compound(pose));
    out.finish()
}
/// The attribute every living entity's first tick makes (`removeFrost`).
const SPEED_ATTRIBUTE: &str = "minecraft:movement_speed";
/// Vanilla 26.3 `Entity.setXRot`: finite pitch is clamped after modulo 360, non-finite pitch resets to 0.0.
fn normalize_pitch(pitch: f32) -> f32 {
    if pitch.is_finite() {
        (pitch % 360.0).clamp(-90.0, 90.0)
    } else {
        0.0
    }
}

pub fn armor_stand_from_nbt(tag: &Tag, id: u32) -> Option<ArmorStand> {
    let rot = rotation(tag);
    let mut a = ArmorStand::new(id, position(tag)?, rot[0]);
    // Entity.load calls ArmorStand.setYBodyRot, which only sets the old body and both head angles. Current body rotation starts at zero.
    a.body_yaw = 0.0;
    a.pitch = normalize_pitch(rot[1]);
    // Entity.load ends with setOldPosAndRot.
    a.previous_pitch = a.pitch;
    a.enchantment_fall_distance = float(tag.get("fall_distance")).unwrap_or(0.0);
    // AttributeMap.load makes an instance for each saved attribute.
    a.speed_instance = matches!(tag.get("attributes"), Some(Tag::List(list))
        if list.iter().any(|attr| text(attr.get("id")).as_deref() == Some(SPEED_ATTRIBUTE)));
    a.core.velocity = loaded_motion(tag);
    a.health = float(tag.get("Health")).unwrap_or(20.0) as f32;
    a.death_time = number(tag.get("DeathTime")).unwrap_or(0) as i16;
    a.fire_ticks = i32::from(number(tag.get("Fire")).unwrap_or(0) as i16);
    a.custom_name = tag.get("CustomName").map(name_text);
    // Entity.load and LivingEntity.readAdditionalSaveData.
    a.hurt_time = i32::from(number(tag.get("HurtTime")).unwrap_or(0) as i16);
    a.air = number(tag.get("Air")).map_or(300, |v| v as i32);
    a.fall_flying = flag(tag, "FallFlying");
    a.impulse_grace =
        number(tag.get("current_impulse_context_reset_grace_time")).map_or(0, |v| v as i32);
    a.name_visible = flag(tag, "CustomNameVisible");
    if let Some(eq) = tag.get("equipment") {
        a.equipment = sunrise_items::equipment::Equipment::read(eq);
    }
    a.live.load(tag.get("attributes"), |_| true);
    a.small = flag(tag, "Small");
    a.show_arms = flag(tag, "ShowArms");
    a.disabled_slots = number(tag.get("DisabledSlots")).unwrap_or(0) as i32;
    a.no_base_plate = flag(tag, "NoBasePlate");
    a.invisible = flag(tag, "Invisible");
    a.marker = flag(tag, "Marker");
    a.no_gravity = flag(tag, "NoGravity");
    a.ground.on_ground = flag(tag, "OnGround");
    // ArmorStand.readAdditionalSaveData: each part of `Pose` that is a list of three numbers, the others staying at their defaults.
    if let Some(pose) = tag.get("Pose") {
        for (rotation, key) in a.pose.iter_mut().zip(ArmorStand::POSE_KEYS) {
            if let Some(Tag::List(values)) = pose.get(key)
                && values.len() == 3
            {
                for (r, v) in rotation.iter_mut().zip(values) {
                    *r = float(Some(v)).unwrap_or(0.0) as f32;
                }
            }
        }
    }
    Some(a)
}
