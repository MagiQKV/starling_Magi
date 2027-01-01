use super::projectile_fields::{PassthroughKeys, write_optional};
use super::{
    Base, Tag, Vec3, ground_from_nbt, loaded_motion, position, put, rotation, string, text,
};
use crate::store::codec::{Decoded, FamilyCodec};
use crate::{entities::Cushion, store::base::EntityBase};
use sunrise_core::nbt::Compound;

/// The cushion keys beside the base: the block it sits on and its `DyeColor` ordinal.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CushionFields {
    pub block_pos: Option<[i32; 3]>,
    pub color: u8,
    pub passthrough: PassthroughKeys,
}

pub struct CushionCodec;

impl FamilyCodec<CushionFields> for CushionCodec {
    const OWNS: &'static [&'static str] = &["block_pos", "color", "invulnerable_time", "Team"];

    fn write_fields(value: &CushionFields, out: &mut Compound) {
        let block_pos = value.block_pos.map(|pos| Tag::IntArray(pos.to_vec()));
        write_optional(out, "block_pos", &block_pos);
        let name = sunrise_level::dyes::DYE_NAMES[usize::from(value.color.min(15))];
        out.insert("color".into(), string(name));
        value.passthrough.write(out);
    }

    fn read_fields(tag: &Compound) -> Decoded<CushionFields> {
        let block_pos = match tag.get_str("block_pos") {
            Some(Tag::IntArray(v)) if v.len() == 3 => Some([v[0], v[1], v[2]]),
            _ => None,
        };
        let color = crate::entities::dye_index(
            &text(tag.get_str("color")).unwrap_or_else(|| "white".into()),
        );
        Decoded::Known(CushionFields {
            block_pos,
            color,
            passthrough: PassthroughKeys::read(tag),
        })
    }

    fn finalize(value: &mut CushionFields) {
        value.color = value.color.min(15);
    }
}

/// `Cushion.addAdditionalSaveData`: the block it sits on and its colour.
pub fn cushion_to_nbt(c: &Cushion, base: &EntityBase, raw: Option<&Tag>) -> Tag {
    // A block-attached cushion never moves or turns: Motion and pitch stay as loaded.
    let (on_ground, fall_distance) = raw.map_or((false, 0.0), ground_from_nbt);
    let base = Base {
        id: "minecraft:cushion",
        uuid: base.uuid,
        position: base.position(),
        motion: raw.map_or(Vec3::ZERO, loaded_motion),
        rotation: [c.yaw, raw.map_or(0.0, |raw| rotation(raw)[1])],
        on_ground,
        fall_distance,
    };
    let mut tag = base.tag(raw);
    if let Tag::Compound(map) = &mut tag {
        let fields = CushionFields {
            block_pos: Some(c.pos),
            color: c.color,
            passthrough: PassthroughKeys::default(),
        };
        CushionCodec::write_fields(&fields, map);
    }
    if let Some(name) = &c.custom_name {
        put(&mut tag, "CustomName", name.clone());
    }
    tag
}
/// The block position, yaw and colour of a saved cushion; the caller's base takes the position.
pub fn cushion_from_nbt(tag: &Tag) -> Option<Cushion> {
    let position = position(tag)?;
    let Tag::Compound(map) = tag else {
        return None;
    };
    let Decoded::Known(mut fields) = CushionCodec::read_fields(map) else {
        return None;
    };
    CushionCodec::finalize(&mut fields);
    let pos = fields.block_pos.unwrap_or([
        position.x.floor() as i32,
        position.y.floor() as i32,
        position.z.floor() as i32,
    ]);
    let yaw = match tag.get("Rotation") {
        Some(Tag::List(l)) => l
            .first()
            .and_then(|v| crate::save::float(Some(v)))
            .unwrap_or(0.0) as f32,
        _ => 0.0,
    };
    Some(Cushion {
        attachment_lifetime: Default::default(),
        pos,
        yaw,
        color: fields.color,
        check_interval: 0,
        custom_name: tag.get("CustomName").cloned(),
    })
}
