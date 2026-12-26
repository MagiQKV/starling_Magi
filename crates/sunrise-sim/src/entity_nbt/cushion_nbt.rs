use super::{
    Base, Tag, Vec3, ground_from_nbt, loaded_motion, position, put, rotation, string, text,
};
use crate::entities::Cushion;

/// `Cushion.addAdditionalSaveData`: the block it sits on and its colour.
pub fn cushion_to_nbt(c: &Cushion, uuid: [i32; 4], raw: Option<&Tag>) -> Tag {
    // A block-attached cushion never moves or turns: Motion and pitch stay as loaded.
    let (on_ground, fall_distance) = raw.map_or((false, 0.0), ground_from_nbt);
    let base = Base {
        id: "minecraft:cushion",
        uuid,
        position: c.position,
        motion: raw.map_or(Vec3::ZERO, loaded_motion),
        rotation: [c.yaw, raw.map_or(0.0, |raw| rotation(raw)[1])],
        on_ground,
        fall_distance,
    };
    let mut tag = base.tag(raw);
    put(&mut tag, "block_pos", Tag::IntArray(c.pos.to_vec()));
    put(&mut tag, "color", string(c.color_name()));
    if let Some(name) = &c.custom_name {
        put(&mut tag, "CustomName", name.clone());
    }
    tag
}
/// The position, block position, yaw and colour of a saved cushion.
pub fn cushion_from_nbt(tag: &Tag, id: u32) -> Option<Cushion> {
    let position = position(tag)?;
    let pos = match tag.get("block_pos") {
        Some(Tag::IntArray(v)) if v.len() == 3 => [v[0], v[1], v[2]],
        _ => [
            position.x.floor() as i32,
            position.y.floor() as i32,
            position.z.floor() as i32,
        ],
    };
    let yaw = match tag.get("Rotation") {
        Some(Tag::List(l)) => l
            .first()
            .and_then(|v| crate::save::float(Some(v)))
            .unwrap_or(0.0) as f32,
        _ => 0.0,
    };
    let color =
        crate::entities::dye_index(&text(tag.get("color")).unwrap_or_else(|| "white".into()));
    Some(Cushion {
        attachment_lifetime: Default::default(),
        join: Default::default(),
        id,
        position,
        pos,
        yaw,
        color,
        check_interval: 0,
        custom_name: tag.get("CustomName").cloned(),
    })
}
