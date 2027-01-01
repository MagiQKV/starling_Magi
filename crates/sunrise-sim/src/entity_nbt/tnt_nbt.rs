use super::projectile_fields::{PassthroughKeys, write_optional};
use super::{Base, Tag, Vec3, put, short_value, uuid_from_tag};
use crate::store::codec::{Decoded, FamilyCodec};
use sunrise_core::nbt::Compound;

/// The primed TNT keys beside the base: its fuse, block state and explosion power.
#[derive(Clone, Debug, PartialEq)]
pub struct TntFields {
    pub fuse: i32,
    pub block_state: Option<Tag>,
    pub explosion_power: f32,
    pub passthrough: PassthroughKeys,
}

impl Default for TntFields {
    fn default() -> Self {
        Self {
            fuse: 80,
            block_state: None,
            explosion_power: 4.0,
            passthrough: PassthroughKeys::default(),
        }
    }
}

pub struct TntCodec;

impl FamilyCodec<TntFields> for TntCodec {
    const OWNS: &'static [&'static str] = &[
        "fuse",
        "block_state",
        "explosion_power",
        "owner",
        "invulnerable_time",
        "Team",
    ];

    fn write_fields(value: &TntFields, out: &mut Compound) {
        out.insert("fuse".into(), Tag::Short(value.fuse as i16));
        if value.explosion_power != 4.0 {
            out.insert(
                "explosion_power".into(),
                Tag::Float(value.explosion_power.to_bits()),
            );
        } else {
            out.remove_str("explosion_power");
        }
        write_optional(out, "block_state", &value.block_state);
        value.passthrough.write(out);
    }

    fn read_fields(tag: &Compound) -> Decoded<TntFields> {
        Decoded::Known(TntFields {
            fuse: short_value(tag.get_str("fuse"), 80),
            block_state: tag.get_str("block_state").cloned(),
            explosion_power: explosion_power_value(tag.get_str("explosion_power")),
            passthrough: PassthroughKeys::read(tag),
        })
    }

    fn finalize(value: &mut TntFields) {
        value.fuse = i32::from(value.fuse as i16);
        value.explosion_power = value.explosion_power.clamp(0.0, 128.0);
    }
}

/// `getFloatOr("explosion_power", 4.0)` clamped to 0..128; any numeric tag counts, not only a float.
fn explosion_power_value(tag: Option<&Tag>) -> f32 {
    let power = match tag {
        Some(Tag::Byte(v)) => f32::from(*v),
        Some(Tag::Short(v)) => f32::from(*v),
        Some(Tag::Int(v)) => *v as f32,
        Some(Tag::Long(v)) => *v as f32,
        Some(Tag::Float(bits)) => f32::from_bits(*bits),
        Some(Tag::Double(bits)) => f64::from_bits(*bits) as f32,
        _ => 4.0,
    };
    power.clamp(0.0, 128.0)
}

/// `PrimedTnt.readAdditionalSaveData`: `explosion_power`, 4 by default and clamped to 0..128.
pub fn tnt_power(tag: &Tag) -> f32 {
    explosion_power_value(tag.get("explosion_power"))
}

/// Set or clear `NoGravity` on an entity compound tag.
pub fn set_no_gravity_tag(tag: &mut Tag, no_gravity: bool) {
    if no_gravity {
        put(tag, "NoGravity", Tag::Byte(1));
    } else if let Tag::Compound(map) = tag {
        map.remove_str("NoGravity");
    }
}

#[allow(clippy::too_many_arguments)]
fn tnt_to_nbt_inner(
    position: Vec3,
    motion: Vec3,
    on_ground: bool,
    fall_distance: f64,
    fuse: i32,
    power: f32,
    block_state: Tag,
    rotation: [f32; 2],
    uuid: [i32; 4],
    owner: Option<[i32; 4]>,
    no_gravity: Option<bool>,
    raw: Option<&Tag>,
) -> Tag {
    let mut tag = Base {
        id: "minecraft:tnt",
        uuid,
        position,
        motion,
        rotation,
        on_ground,
        fall_distance,
    }
    .tag(raw);
    if let Tag::Compound(map) = &mut tag {
        let fields = TntFields {
            fuse,
            block_state: Some(block_state),
            explosion_power: power,
            passthrough: PassthroughKeys::default(),
        };
        TntCodec::write_fields(&fields, map);
    }
    if let Some(owner) = owner {
        put(&mut tag, "owner", Tag::IntArray(owner.to_vec()));
    }
    if let Some(no_gravity) = no_gravity {
        set_no_gravity_tag(&mut tag, no_gravity);
    }
    tag
}

/// `PrimedTnt.addAdditionalSaveData`: its `fuse` and, when it is not the default, its `explosion_power`, the encoded live block state, and its `owner` (`EntityReference.store`). With no live owner, a loaded `owner` stays as the raw compound has it.
#[allow(clippy::too_many_arguments)]
pub fn tnt_to_nbt(
    position: Vec3,
    motion: Vec3,
    on_ground: bool,
    fall_distance: f64,
    fuse: i32,
    power: f32,
    block_state: Tag,
    rotation: [f32; 2],
    uuid: [i32; 4],
    owner: Option<[i32; 4]>,
    raw: Option<&Tag>,
) -> Tag {
    tnt_to_nbt_inner(
        position,
        motion,
        on_ground,
        fall_distance,
        fuse,
        power,
        block_state,
        rotation,
        uuid,
        owner,
        None,
        raw,
    )
}

/// `tnt_to_nbt` with an explicit live `NoGravity` flag that sets or clears `raw`.
#[allow(clippy::too_many_arguments)]
pub fn tnt_to_nbt_with_no_gravity(
    position: Vec3,
    motion: Vec3,
    on_ground: bool,
    fall_distance: f64,
    fuse: i32,
    power: f32,
    block_state: Tag,
    rotation: [f32; 2],
    uuid: [i32; 4],
    owner: Option<[i32; 4]>,
    no_gravity: bool,
    raw: Option<&Tag>,
) -> Tag {
    tnt_to_nbt_inner(
        position,
        motion,
        on_ground,
        fall_distance,
        fuse,
        power,
        block_state,
        rotation,
        uuid,
        owner,
        Some(no_gravity),
        raw,
    )
}
/// `PrimedTnt.readAdditionalSaveData`: `EntityReference.read(input, "owner")`.
pub fn tnt_owner(tag: &Tag) -> Option<[i32; 4]> {
    uuid_from_tag(tag.get("owner"))
}
