use super::{
    Base, Compound, EntityTagWriter, Tag, Vec3, flag, flag_value, float, floats, loaded_motion,
    name_text, number, position, put_live_attributes, rotation, string, text,
};
use crate::{
    entities::ArmorStand,
    store::{
        base::EntityBase,
        codec::{Decoded, FamilyCodec},
    },
};

/// The armor stand's family codec over [`ArmorStandFields`].
pub struct ArmorStandCodec;

/// `LivingEntity` and `ArmorStand` save fields the stand models; equipment and attributes stay with [`armor_stand_tag`].
#[derive(Clone, Debug, PartialEq)]
pub struct ArmorStandFields {
    pub health: f32,
    pub hurt_time: i16,
    pub death_time: i16,
    pub impulse_grace: i32,
    pub fall_flying: bool,
    pub invisible: bool,
    pub small: bool,
    pub show_arms: bool,
    pub disabled_slots: i32,
    pub no_base_plate: bool,
    pub marker: bool,
    pub pose: [[f32; 3]; 6],
}

impl ArmorStandFields {
    pub fn of(a: &ArmorStand) -> Self {
        Self {
            health: a.health,
            hurt_time: a.hurt_time as i16,
            death_time: a.death_time,
            impulse_grace: a.impulse_grace,
            fall_flying: a.fall_flying,
            invisible: a.invisible,
            small: a.small,
            show_arms: a.show_arms,
            disabled_slots: a.disabled_slots,
            no_base_plate: a.no_base_plate,
            marker: a.marker,
            pose: a.pose,
        }
    }

    fn apply(self, a: &mut ArmorStand) {
        a.health = self.health;
        a.hurt_time = i32::from(self.hurt_time);
        a.death_time = self.death_time;
        a.impulse_grace = self.impulse_grace;
        a.fall_flying = self.fall_flying;
        a.invisible = self.invisible;
        a.small = self.small;
        a.show_arms = self.show_arms;
        a.disabled_slots = self.disabled_slots;
        a.no_base_plate = self.no_base_plate;
        a.marker = self.marker;
        a.pose = self.pose;
    }
}

/// `LivingEntity.addAdditionalSaveData`'s modelled fields, in save order.
fn living_entries(f: &ArmorStandFields) -> [(&'static str, Tag); 5] {
    [
        ("Health", Tag::Float(f.health.to_bits())),
        ("HurtTime", Tag::Short(f.hurt_time)),
        ("DeathTime", Tag::Short(f.death_time)),
        (
            "current_impulse_context_reset_grace_time",
            Tag::Int(f.impulse_grace),
        ),
        ("FallFlying", Tag::Byte(i8::from(f.fall_flying))),
    ]
}

/// `ArmorStand.addAdditionalSaveData`, in save order; `None` is a key it leaves out.
fn stand_entries(f: &ArmorStandFields) -> [(&'static str, Option<Tag>); 7] {
    // The `Pose` parts that are not default.
    let pose: Vec<(&str, Tag)> = ArmorStand::POSE_KEYS
        .into_iter()
        .zip(f.pose)
        .zip(ArmorStand::DEFAULT_POSE)
        .filter(|((_, rotation), default)| rotation != default)
        .map(|((key, rotation), _)| (key, floats(&rotation)))
        .collect();
    [
        ("Invisible", Some(Tag::Byte(i8::from(f.invisible)))),
        ("Small", Some(Tag::Byte(i8::from(f.small)))),
        ("ShowArms", Some(Tag::Byte(i8::from(f.show_arms)))),
        ("DisabledSlots", Some(Tag::Int(f.disabled_slots))),
        ("NoBasePlate", Some(Tag::Byte(i8::from(f.no_base_plate)))),
        ("Marker", f.marker.then_some(Tag::Byte(1))),
        ("Pose", Some(Tag::compound(pose))),
    ]
}

impl FamilyCodec<ArmorStandFields> for ArmorStandCodec {
    const OWNS: &'static [&'static str] = &[
        "NoAI",
        "PersistenceRequired",
        "Health",
        "HurtTime",
        "DeathTime",
        "AbsorptionAmount",
        "current_impulse_context_reset_grace_time",
        "current_explosion_impact_pos",
        "attributes",
        "active_effects",
        "FallFlying",
        "sleeping_pos",
        "Brain",
        "last_hurt_by_player",
        "last_hurt_by_player_memory_time",
        "last_hurt_by_mob",
        "ticks_since_last_hurt_by_mob",
        "equipment",
        "locator_bar_icon",
        "Invisible",
        "Small",
        "ShowArms",
        "DisabledSlots",
        "NoBasePlate",
        "Marker",
        "Pose",
        "invulnerable_time",
        "Team",
    ];

    fn write_fields(value: &ArmorStandFields, out: &mut Compound) {
        let living = living_entries(value).map(|(key, tag)| (key, Some(tag)));
        for (key, tag) in living.into_iter().chain(stand_entries(value)) {
            if let Some(tag) = tag {
                out.insert(key.into(), tag);
            }
        }
    }

    fn read_fields(tag: &Compound) -> Decoded<ArmorStandFields> {
        let mut pose = ArmorStand::DEFAULT_POSE;
        // ArmorStand.readAdditionalSaveData: each part of `Pose` that is a list of three numbers, the others staying at their defaults.
        if let Some(Tag::Compound(saved)) = tag.get_str("Pose") {
            for (rotation, key) in pose.iter_mut().zip(ArmorStand::POSE_KEYS) {
                if let Some(Tag::List(values)) = saved.get_str(key)
                    && values.len() == 3
                {
                    for (r, v) in rotation.iter_mut().zip(values) {
                        *r = float(Some(v)).unwrap_or(0.0) as f32;
                    }
                }
            }
        }
        let on = |key| flag_value(tag.get_str(key), false);
        let mut fields = ArmorStandFields {
            health: float(tag.get_str("Health")).unwrap_or(20.0) as f32,
            hurt_time: number(tag.get_str("HurtTime")).unwrap_or(0) as i16,
            death_time: number(tag.get_str("DeathTime")).unwrap_or(0) as i16,
            impulse_grace: number(tag.get_str("current_impulse_context_reset_grace_time"))
                .map_or(0, |v| v as i32),
            fall_flying: on("FallFlying"),
            invisible: on("Invisible"),
            small: on("Small"),
            show_arms: on("ShowArms"),
            disabled_slots: number(tag.get_str("DisabledSlots")).unwrap_or(0) as i32,
            no_base_plate: on("NoBasePlate"),
            marker: on("Marker"),
            pose,
        };
        Self::finalize(&mut fields);
        Decoded::Known(fields)
    }

    /// `LivingEntity.setHealth`'s lower clamp (a NaN stays) and the `Rotations` constructor's `% 360`, non-finite parts reading 0.
    fn finalize(value: &mut ArmorStandFields) {
        if value.health < 0.0 {
            value.health = 0.0;
        }
        for r in value.pose.iter_mut().flatten() {
            *r = if r.is_finite() { *r % 360.0 } else { 0.0 };
        }
    }
}

/// ArmorStand.addAdditionalSaveData with LivingEntity's `equipment`.
pub fn armor_stand_to_nbt(
    a: &ArmorStand,
    base: &EntityBase,
    raw: Option<&Tag>,
    items: &crate::items::Items,
) -> Tag {
    armor_stand_tag(a, base, raw, items, true)
}

pub fn armor_stand_tag(
    a: &ArmorStand,
    base: &EntityBase,
    raw: Option<&Tag>,
    items: &crate::items::Items,
    include_id: bool,
) -> Tag {
    let writer = Base {
        id: "minecraft:armor_stand",
        uuid: base.uuid,
        position: base.position(),
        motion: base.velocity,
        rotation: [base.yaw, base.pitch],
        on_ground: a.ground.on_ground,
        fall_distance: base.fall_distance,
    };
    let mut out = EntityTagWriter::new(raw);
    out.saved
        .insert("Fire".into(), Tag::Short(base.fire_ticks as i16));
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
            .get_str("CustomName")
            .is_some_and(|t| name_text(t) == *name)
    {
        out.saved.insert(
            "CustomName".into(),
            crate::scoreboard::json_to_tag(&name.component()),
        );
    }
    out.remove(&"NoAI".into());
    out.remove(&"PersistenceRequired".into());
    writer.write(&mut out, include_id);

    // LivingEntity.addAdditionalSaveData.
    let fields = ArmorStandFields::of(a);
    let [health, hurt_time, death_time, grace, fall_flying] = living_entries(&fields);
    for (key, tag) in [health, hurt_time, death_time] {
        out.insert(key.into(), tag);
    }
    out.retain_or("AbsorptionAmount", || Tag::Float(0));
    out.insert(grace.0.into(), grace.1);
    out.retain("current_explosion_impact_pos");
    out.retain_or("attributes", || Tag::List(Vec::new()));
    // `removeFrost`'s first-tick movement_speed, over a saved list without it.
    if a.speed_instance
        && let Some(Tag::List(list)) = out.fields.get_str_mut("attributes")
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
    out.insert(fall_flying.0.into(), fall_flying.1);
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
    for (key, tag) in stand_entries(&fields) {
        match tag {
            Some(tag) => {
                out.insert(key.into(), tag);
            }
            None => {
                out.remove(&key.into());
            }
        }
    }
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

/// The stand body, its position, loaded motion, normalized rotation and fall distance.
pub fn armor_stand_from_nbt(tag: &Tag) -> Option<(ArmorStand, Vec3, Vec3, [f32; 2], f64)> {
    let rot = rotation(tag);
    let at = position(tag)?;
    let Tag::Compound(saved) = tag else {
        return None;
    };
    let mut a = ArmorStand::new(at, rot[0]);
    // Entity.load calls ArmorStand.setYBodyRot, which only sets the old body and both head angles. Current body rotation starts at zero.
    a.body_yaw = 0.0;
    let pitch = normalize_pitch(rot[1]);
    // Entity.load ends with setOldPosAndRot.
    a.previous_pitch = pitch;
    let fall_distance = float(tag.get("fall_distance")).unwrap_or(0.0);
    // AttributeMap.load makes an instance for each saved attribute.
    a.speed_instance = matches!(tag.get("attributes"), Some(Tag::List(list))
        if list.iter().any(|attr| text(attr.get("id")).as_deref() == Some(SPEED_ATTRIBUTE)));
    let motion = loaded_motion(tag);
    let Decoded::Known(fields) = ArmorStandCodec::read_fields(saved) else {
        return None;
    };
    fields.apply(&mut a);
    a.custom_name = tag.get("CustomName").map(name_text);
    // Entity.load and LivingEntity.readAdditionalSaveData.
    a.air = number(tag.get("Air")).map_or(300, |v| v as i32);
    a.name_visible = flag(tag, "CustomNameVisible");
    if let Some(eq) = tag.get("equipment") {
        a.equipment = sunrise_items::equipment::Equipment::read(eq);
    }
    a.live.load(tag.get("attributes"), |_| true);
    a.no_gravity = flag(tag, "NoGravity");
    a.ground.on_ground = flag(tag, "OnGround");
    Some((a, at, motion, [rot[0], pitch], fall_distance))
}
