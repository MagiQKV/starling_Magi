use super::projectile_fields::{PassthroughKeys, write_optional};
use super::{Base, Tag, Vec3, flag_value, float, motion, number, position, string, text};
use crate::falling_block::Damage;
use crate::store::codec::{Decoded, FamilyCodec};
use sunrise_core::nbt::Compound;

/// The falling block keys beside the base: its state, timer, drop and fall damage rules and block entity data.
#[derive(Clone, Debug, PartialEq)]
pub struct FallingBlockFields {
    pub block_state: Tag,
    pub time: i32,
    pub drop_item: bool,
    pub damage: Damage,
    pub tile_entity_data: Option<Tag>,
    pub passthrough: PassthroughKeys,
}

impl Default for FallingBlockFields {
    fn default() -> Self {
        Self {
            block_state: string("minecraft:sand"),
            time: 0,
            drop_item: true,
            damage: Damage::default(),
            tile_entity_data: None,
            passthrough: PassthroughKeys::default(),
        }
    }
}

pub struct FallingBlockCodec;

/// `BlockTags.ANVIL`: the state is an anvil, chipped or damaged.
fn is_anvil_state(state: &Tag) -> bool {
    let name = match state {
        Tag::String(_) => text(Some(state)),
        _ => text(state.get("Name")),
    };
    name.is_some_and(|name| name.ends_with("anvil"))
}

impl FamilyCodec<FallingBlockFields> for FallingBlockCodec {
    const OWNS: &'static [&'static str] = &[
        "BlockState",
        "Time",
        "DropItem",
        "HurtEntities",
        "FallHurtMax",
        "FallHurtAmount",
        "CancelDrop",
        "TileEntityData",
        "invulnerable_time",
        "Team",
    ];

    fn write_fields(value: &FallingBlockFields, out: &mut Compound) {
        for (key, field) in [
            ("BlockState", value.block_state.clone()),
            ("Time", Tag::Int(value.time)),
            ("DropItem", Tag::Byte(i8::from(value.drop_item))),
            (
                "HurtEntities",
                Tag::Byte(i8::from(value.damage.hurt_entities)),
            ),
            ("CancelDrop", Tag::Byte(i8::from(value.damage.cancel_drop))),
            (
                "FallHurtAmount",
                Tag::Float(value.damage.per_distance.to_bits()),
            ),
            ("FallHurtMax", Tag::Int(value.damage.max)),
        ] {
            out.insert(key.into(), field);
        }
        write_optional(out, "TileEntityData", &value.tile_entity_data);
        value.passthrough.write(out);
    }

    fn read_fields(tag: &Compound) -> Decoded<FallingBlockFields> {
        let block_state = tag
            .get_str("BlockState")
            .cloned()
            .unwrap_or_else(|| string("minecraft:sand"));
        let anvil = is_anvil_state(&block_state);
        Decoded::Known(FallingBlockFields {
            time: number(tag.get_str("Time")).unwrap_or(0) as i32,
            drop_item: flag_or_value(tag, "DropItem", true),
            damage: Damage {
                hurt_entities: flag_or_value(tag, "HurtEntities", anvil),
                cancel_drop: flag_or_value(tag, "CancelDrop", false),
                per_distance: float(tag.get_str("FallHurtAmount")).unwrap_or(0.0) as f32,
                max: number(tag.get_str("FallHurtMax")).unwrap_or(40) as i32,
            },
            tile_entity_data: tag.get_str("TileEntityData").cloned(),
            block_state,
            passthrough: PassthroughKeys::read(tag),
        })
    }

    fn finalize(_value: &mut FallingBlockFields) {}
}

/// `getBooleanOr(key, default)` over a compound's own entry.
fn flag_or_value(tag: &Compound, key: &str, default: bool) -> bool {
    flag_value(tag.get_str(key), default)
}

/// `FallingBlockEntity`: BlockState, Time, DropItem, HurtEntities.
#[allow(clippy::too_many_arguments)]
pub fn falling_block_to_nbt(
    state: Tag,
    position: Vec3,
    motion: Vec3,
    time: i32,
    drop_item: bool,
    damage: crate::falling_block::Damage,
    fall_distance: f64,
    on_ground: bool,
    rotation: [f32; 2],
    uuid: [i32; 4],
) -> Tag {
    falling_block_to_nbt_with_no_gravity(
        state,
        position,
        motion,
        time,
        drop_item,
        damage,
        fall_distance,
        on_ground,
        rotation,
        uuid,
        false,
    )
}

/// `falling_block_to_nbt` with an explicit live `NoGravity` flag.
#[allow(clippy::too_many_arguments)]
pub fn falling_block_to_nbt_with_no_gravity(
    state: Tag,
    position: Vec3,
    motion: Vec3,
    time: i32,
    drop_item: bool,
    damage: crate::falling_block::Damage,
    fall_distance: f64,
    on_ground: bool,
    rotation: [f32; 2],
    uuid: [i32; 4],
    no_gravity: bool,
) -> Tag {
    let base = Base {
        id: "minecraft:falling_block",
        uuid,
        position,
        motion,
        rotation,
        on_ground,
        fall_distance,
    };
    let mut tag = base.tag(None);
    if let Tag::Compound(map) = &mut tag {
        let fields = FallingBlockFields {
            block_state: state,
            time,
            drop_item,
            damage,
            ..FallingBlockFields::default()
        };
        FallingBlockCodec::write_fields(&fields, map);
    }
    super::tnt_nbt::set_no_gravity_tag(&mut tag, no_gravity);
    tag
}
/// (block state tag, position, motion, time, fall distance)
pub fn falling_block_from_nbt(tag: &Tag) -> Option<(Tag, Vec3, Vec3, i32, f64)> {
    let position = position(tag)?;
    let Tag::Compound(map) = tag else {
        return None;
    };
    let Decoded::Known(mut fields) = FallingBlockCodec::read_fields(map) else {
        return None;
    };
    FallingBlockCodec::finalize(&mut fields);
    Some((
        fields.block_state,
        position,
        motion(tag),
        fields.time,
        float(tag.get("fall_distance")).unwrap_or(0.0),
    ))
}
