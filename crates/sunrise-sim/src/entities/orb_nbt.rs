use super::{Base, flag, motion, position, rotation};
use crate::{
    entities::ExperienceOrb,
    nbt_path::int_value,
    save::{float, number, put},
};
use sunrise_core::nbt::Tag;

/// `ExperienceOrb`: Fire, Health, Age, Value, Count.
pub fn orb_to_nbt(o: &ExperienceOrb, uuid: [i32; 4]) -> Tag {
    let base = Base {
        id: "minecraft:experience_orb",
        uuid,
        position: o.core.position,
        motion: o.core.velocity,
        rotation: o.rotation,
        on_ground: o.ground.on_ground,
        fall_distance: o.fall_distance,
    };
    let mut tag = base.tag(None);
    for (key, value) in [
        ("Fire", Tag::Short(o.fire_ticks as i16)),
        ("Health", Tag::Short(o.health as i16)),
        ("Air", Tag::Short(o.air as i16)),
        // `putShort("Age", (short) age)`.
        ("Age", Tag::Short(o.age as i16)),
        ("Value", Tag::Short(o.value as i16)),
        ("Count", Tag::Int(o.count.min(i32::MAX as u32) as i32)),
    ] {
        put(&mut tag, key, value);
    }
    // Entity.saveWithoutId writes NoGravity only when set.
    if o.no_gravity {
        put(&mut tag, "NoGravity", Tag::Byte(1));
    }
    tag
}
/// One orb with its merged `Count`.
pub fn orbs_from_nbt(tag: &Tag) -> Vec<ExperienceOrb> {
    let Some(position) = position(tag) else {
        return Vec::new();
    };
    // `ExperienceOrb.readAdditionalSaveData`: `input.read("Count", ExtraCodecs.POSITIVE_INT).orElse(1)`.
    let count = number(tag.get("Count"))
        .map(|n| n as i32)
        .filter(|&n| n >= 1)
        .unwrap_or(1) as u32;
    let orb = ExperienceOrb {
        size_answer: None,
        fire_ticks: number(tag.get("Fire")).unwrap_or(0) as i16 as i32,
        attachment_lifetime: Default::default(),
        fall_distance: float(tag.get("fall_distance")).unwrap_or(0.0),
        rotation: rotation(tag),
        no_gravity: flag(tag, "NoGravity"),
        core: crate::entity_core::EntityCore::new(0, position, motion(tag)),
        previous: position,
        // `getShortOr("Value", 0)`, unclamped.
        value: number(tag.get("Value")).unwrap_or(0) as i16 as i32,
        // `getShortOr("Age", 0)`: a signed short, unclamped.
        age: tag.get("Age").and_then(int_value).unwrap_or(0) as i16 as i32,
        ground: sunrise_world::ground_support::GroundState::from_ground_flag(flag(tag, "OnGround")),
        count,
        ticks: 0,
        health: number(tag.get("Health")).unwrap_or(5) as i32,
        air: number(tag.get("Air")).map_or(300, |air| air as i32), // getIntOr("Air", max)
        // ExperienceOrb's transient followingPlayer is never saved, so a loaded orb starts without one.
        following: None,
    };
    vec![orb]
}
