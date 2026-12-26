use super::{Base, flag, motion, position, rotation};
use crate::{
    entities::ItemEntity,
    nbt_path::int_value,
    save::{float, item_from_nbt, number, put},
};
use sunrise_core::{geometry::Vec3, nbt::Tag};

/// Save `ItemEntity` using its loaded item prototype, including for transfers.
pub fn item_entity_to_nbt(
    e: &ItemEntity,
    uuid: [i32; 4],
    raw: Option<&Tag>,
    items: &crate::items::Items,
) -> Tag {
    let base = Base {
        id: "minecraft:item",
        uuid,
        position: e.core.position,
        motion: e.core.velocity,
        rotation: e.rotation,
        on_ground: e.ground.on_ground,
        fall_distance: e.fall_distance,
    };
    let mut tag = base.non_mob_tag(raw);
    if e.stack.count > 0 && &*e.stack.item != "minecraft:air" {
        let item = sunrise_items::item_nbt::item_to_nbt(&e.stack, items);
        put(&mut tag, "Item", item);
    } else if let Tag::Compound(map) = &mut tag {
        map.remove(&"Item".into());
    }
    for (key, value) in [
        ("Health", Tag::Short(e.health as i16)),
        ("Fire", Tag::Short(e.fire_ticks as i16)),
        ("Age", Tag::Short(e.age as i16)),
        ("PickupDelay", Tag::Short(e.pickup_delay as i16)),
    ] {
        put(&mut tag, key, value);
    }
    if let Some(thrower) = e.thrower {
        put(&mut tag, "Thrower", Tag::IntArray(thrower.to_vec()));
    } else if let Tag::Compound(map) = &mut tag {
        map.remove(&"Thrower".into());
    }
    if let Some(target) = e.target {
        put(&mut tag, "Owner", Tag::IntArray(target.to_vec()));
    } else if let Tag::Compound(map) = &mut tag {
        map.remove(&"Owner".into());
    }
    // Omit the default lifespan so vanilla items keep their original tag set.
    if e.lifespan != ItemEntity::LIFETIME {
        put(&mut tag, "Lifespan", Tag::Int(e.lifespan));
    } else if let Tag::Compound(map) = &mut tag {
        map.remove(&"Lifespan".into());
    }
    tag
}

/// Load item fields with `getShortOr` (floored, then narrowed) and read Owner and Thrower with the numeric UUID codec.
pub fn item_entity_from_nbt(tag: &Tag, id: u32, bob_offset: f32) -> Option<ItemEntity> {
    let stack = item_from_nbt(tag.get("Item")?)?;
    let position = position(tag)?;
    let short = |key, default| match tag.get(key) {
        Some(Tag::Float(v)) => f32::from_bits(*v).floor() as i32 as i16,
        Some(Tag::Double(v)) => f64::from_bits(*v).floor() as i32 as i16,
        other => number(other).unwrap_or(default) as i16,
    };
    Some(ItemEntity {
        size_answer: None,
        attachment_lifetime: Default::default(),
        rotation: rotation(tag),
        no_gravity: flag(tag, "NoGravity"),
        health: i32::from(short("Health", 5)),
        fire_ticks: i32::from(short("Fire", 0)),
        core: crate::entity_core::EntityCore::new(id, position, motion(tag)),
        stack,
        thrower: item_uuid_from_tag(tag.get("Thrower")),
        target: item_uuid_from_tag(tag.get("Owner")),
        previous: position,
        ground: sunrise_world::ground_support::GroundState::from_ground_flag(flag(tag, "OnGround")),
        vertical_collision: false,
        // Entity.load: getDoubleOr, any number widened.
        fall_distance: float(tag.get("fall_distance")).unwrap_or(0.0),
        age: i32::from(short("Age", 0)),
        synced_fire: false,
        stack_revision: 0,
        lifespan: tag
            .get("Lifespan")
            .and_then(int_value)
            .unwrap_or(ItemEntity::LIFETIME),
        pickup_delay: i32::from(short("PickupDelay", 0)),
        bob_offset,
        ticks: 0,
        needs_sync: false,
        stuck: Vec3::ZERO,
        was_touching_water: false,
        // The caller gives it the own random that drew its UUID and bobOffs.
        random: sunrise_core::random::LegacyRandom::new(0),
    })
}

// `TagValueInput.read` retains the first-four partial UUID after boxed Number conversions.
fn item_uuid_from_tag(tag: Option<&Tag>) -> Option<[i32; 4]> {
    let values = sunrise_world::datafix::dynamic::as_int_stream(tag)?;
    values.get(..4)?.try_into().ok()
}
