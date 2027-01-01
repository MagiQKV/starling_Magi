use super::{Base, flag};
use crate::{
    entities::ExperienceOrb,
    nbt_path::int_value,
    save::{number, put},
    store::base::EntityBase,
};
use sunrise_core::{geometry::Vec3, nbt::Tag};

/// `ExperienceOrb`: Fire, Health, Age, Value, Count.
pub fn orb_to_nbt(o: &ExperienceOrb, base: &EntityBase) -> Tag {
    let writer = Base {
        id: "minecraft:experience_orb",
        uuid: base.uuid,
        position: base.position(),
        motion: base.velocity,
        rotation: [base.yaw, base.pitch],
        on_ground: o.ground.on_ground,
        fall_distance: base.fall_distance,
    };
    let mut tag = writer.tag(None);
    for (key, value) in [
        ("Fire", Tag::Short(base.fire_ticks as i16)),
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
    if o.no_gravity || base.synced().no_gravity() {
        put(&mut tag, "NoGravity", Tag::Byte(1));
    } else if let Tag::Compound(map) = &mut tag {
        map.remove_str("NoGravity");
    }
    tag
}
/// One orb's body fields with its merged `Count`.
pub fn orb_from_nbt(tag: &Tag, position: Vec3) -> ExperienceOrb {
    // `ExperienceOrb.readAdditionalSaveData`: `input.read("Count", ExtraCodecs.POSITIVE_INT).orElse(1)`.
    let count = number(tag.get("Count"))
        .map(|n| n as i32)
        .filter(|&n| n >= 1)
        .unwrap_or(1) as u32;
    ExperienceOrb {
        size_answer: None,
        attachment_lifetime: Default::default(),
        no_gravity: flag(tag, "NoGravity"),
        previous: position,
        // `getShortOr("Value", 0)`, unclamped.
        value: number(tag.get("Value")).unwrap_or(0) as i16 as i32,
        // `getShortOr("Age", 0)`: a signed short, unclamped.
        age: tag.get("Age").and_then(int_value).unwrap_or(0) as i16 as i32,
        ground: sunrise_world::ground_support::GroundState::from_ground_flag(flag(tag, "OnGround")),
        count,
        health: number(tag.get("Health")).unwrap_or(5) as i32,
        air: number(tag.get("Air")).map_or(300, |air| air as i32), // getIntOr("Air", max)
        // ExperienceOrb's transient followingPlayer is never saved, so a loaded orb starts without one.
        following: None,
        first_tick: true,
        stuck: Vec3::ZERO,
    }
}
