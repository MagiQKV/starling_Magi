//! Block-attached hanging entities: paintings and item frames.
use super::projectile_fields::{PassthroughKeys, write_optional};
use super::*;
use crate::store::codec::{Decoded, FamilyCodec};

/// The painting keys beside the base: facing, attached block and the keyed variant.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PaintingFields {
    pub block_pos: Option<[i32; 3]>,
    pub facing: u8,
    pub variant: Option<String>,
    pub passthrough: PassthroughKeys,
}

pub struct PaintingCodec;

impl FamilyCodec<PaintingFields> for PaintingCodec {
    const OWNS: &'static [&'static str] = &[
        "facing",
        "block_pos",
        "variant",
        "invulnerable_time",
        "Team",
    ];

    fn write_fields(value: &PaintingFields, out: &mut Compound) {
        out.insert("facing".into(), Tag::Byte(value.facing as i8));
        let block_pos = value.block_pos.map(|pos| Tag::IntArray(pos.to_vec()));
        write_optional(out, "block_pos", &block_pos);
        let variant = value.variant.as_deref().map(string);
        write_optional(out, "variant", &variant);
        value.passthrough.write(out);
    }

    fn read_fields(tag: &Compound) -> Decoded<PaintingFields> {
        Decoded::Known(PaintingFields {
            block_pos: stored_block_pos(tag),
            facing: legacy_direction_index(number(tag.get_str("facing")).unwrap_or(0), 4),
            variant: text(tag.get_str("variant")),
            passthrough: PassthroughKeys::read(tag),
        })
    }

    fn finalize(value: &mut PaintingFields) {
        value.facing %= 4;
    }
}

/// The item frame keys beside the base; `item` is the saved `Item` compound, which callers decode and encode against their `Items`.
#[derive(Clone, Debug, PartialEq)]
pub struct ItemFrameFields {
    pub block_pos: Option<[i32; 3]>,
    pub facing: u8,
    pub rotation: i8,
    pub drop_chance: f32,
    pub invisible: bool,
    pub fixed: bool,
    pub item: Option<Tag>,
    pub passthrough: PassthroughKeys,
}

impl Default for ItemFrameFields {
    fn default() -> Self {
        Self {
            block_pos: None,
            facing: 0,
            rotation: 0,
            drop_chance: 1.0,
            invisible: false,
            fixed: false,
            item: None,
            passthrough: PassthroughKeys::default(),
        }
    }
}

pub struct ItemFrameCodec;

impl FamilyCodec<ItemFrameFields> for ItemFrameCodec {
    const OWNS: &'static [&'static str] = &[
        "Facing",
        "block_pos",
        "ItemRotation",
        "ItemDropChance",
        "Invisible",
        "Fixed",
        "Item",
        "invulnerable_time",
        "Team",
    ];

    fn write_fields(value: &ItemFrameFields, out: &mut Compound) {
        out.insert("Facing".into(), Tag::Byte(value.facing as i8));
        let block_pos = value.block_pos.map(|pos| Tag::IntArray(pos.to_vec()));
        write_optional(out, "block_pos", &block_pos);
        out.insert("ItemRotation".into(), Tag::Byte(value.rotation));
        out.insert(
            "ItemDropChance".into(),
            Tag::Float(value.drop_chance.to_bits()),
        );
        out.insert("Invisible".into(), Tag::Byte(i8::from(value.invisible)));
        out.insert("Fixed".into(), Tag::Byte(i8::from(value.fixed)));
        out.remove_str("Item");
        if let Some(item) = &value.item {
            out.insert("Item".into(), item.clone());
        }
        value.passthrough.write(out);
    }

    fn read_fields(tag: &Compound) -> Decoded<ItemFrameFields> {
        Decoded::Known(ItemFrameFields {
            block_pos: stored_block_pos(tag),
            facing: legacy_direction_index(number(tag.get_str("Facing")).unwrap_or(0), 6),
            // `TagValueInput.getByteOr` narrows before `ItemFrame.setRotation`'s remainder.
            rotation: (tag.get_str("ItemRotation").and_then(int_value).unwrap_or(0) as i8) % 8,
            drop_chance: float(tag.get_str("ItemDropChance")).map_or(1.0, |v| v as f32),
            invisible: flag_value(tag.get_str("Invisible"), false),
            fixed: flag_value(tag.get_str("Fixed"), false),
            item: tag.get_str("Item").cloned(),
            passthrough: PassthroughKeys::read(tag),
        })
    }

    fn finalize(value: &mut ItemFrameFields) {
        value.facing %= 6;
        value.rotation %= 8;
    }
}

/// `BlockAttachedEntity`'s saved `block_pos`: an int array of three, as stored.
fn stored_block_pos(tag: &Compound) -> Option<[i32; 3]> {
    match tag.get_str("block_pos") {
        Some(Tag::IntArray(v)) if v.len() == 3 => Some([v[0], v[1], v[2]]),
        _ => None,
    }
}

/// The pitch `Entity.load` leaves on a hanging entity: `setXRot` ignores a
/// non-finite value and otherwise clamps `xRot % 360` to +-90. `Painting` and
/// `HangingEntity::setDirection` only write the yaw, so the loaded pitch is
/// kept and `Entity.saveWithoutId` writes it back.
pub(super) fn loaded_pitch(raw: Option<&Tag>) -> f32 {
    raw.map_or(0.0, |tag| loaded_rotation(tag)[1])
}
/// `Painting.addAdditionalSaveData`: `facing`, `block_pos` and, for a keyed
/// holder only (`VariantUtils.writeVariant`), `variant`.
pub fn painting_to_nbt(p: &Painting, uuid: [i32; 4], raw: Option<&Tag>) -> Tag {
    let (lo, hi) = p.bounds();
    let base = Base {
        id: "minecraft:painting",
        uuid,
        position: Vec3::new(
            (lo[0] + hi[0]) / 2.0,
            (lo[1] + hi[1]) / 2.0,
            (lo[2] + hi[2]) / 2.0,
        ),
        // BlockAttachedEntity.move and push never call setDeltaMovement (on the server
        // they kill and drop the item instead), and its tick only checks survival, so
        // the Motion stays the one Entity.load read.
        motion: raw.map_or(Vec3::ZERO, loaded_motion),
        rotation: [f32::from(p.facing) * 90.0, loaded_pitch(raw)],
        // BlockAttachedEntity.tick never moves a painting (nor runs baseTick), so its
        // onGround and fallDistance stay the ones Entity.load read.
        on_ground: raw.is_some_and(|raw| flag(raw, "OnGround")),
        fall_distance: raw
            .and_then(|raw| float(raw.get("fall_distance")))
            .unwrap_or(0.0),
    };
    let mut tag = EntityTagWriter::new(raw);
    base.write(&mut tag, true);
    tag.insert("facing".into(), Tag::Byte(p.facing as i8));
    tag.insert("block_pos".into(), Tag::IntArray(p.pos.to_vec()));
    if let Some(key) = &p.variant {
        tag.insert("variant".into(), string(key));
    } else {
        tag.remove(&sunrise_core::nbt::JavaString::from("variant"));
    }
    tag.finish()
}
/// `BlockAttachedEntity.readAdditionalSaveData`: `block_pos` when saved and
/// closer than 16 blocks to the block holding `Pos`; else (a summoned one
/// has none) `setPos` puts it at that block.
pub(super) fn attached_block_pos(tag: &Tag) -> Option<[i32; 3]> {
    let stored = match tag {
        Tag::Compound(map) => stored_block_pos(map),
        _ => None,
    };
    let Some(at) = position(tag) else {
        return stored;
    };
    let here = [
        at.x.floor() as i32,
        at.y.floor() as i32,
        at.z.floor() as i32,
    ];
    // Vec3i.closerThan(blockPosition(), 16): the squared distance under 256.
    let near = |p: &[i32; 3]| {
        (0..3)
            .map(|i| (f64::from(p[i]) - f64::from(here[i])).powi(2))
            .sum::<f64>()
            < 256.0
    };
    Some(stored.filter(near).unwrap_or(here))
}
/// `Direction.from3DDataValue` / `from2DDataValue`: the byte read by
/// `LEGACY_ID_CODEC` indexes the table as `abs(data % modulus)`, never clamped.
pub(super) fn legacy_direction_index(raw: impl TryInto<i64> + Copy, modulus: i64) -> u8 {
    let byte = raw.try_into().unwrap_or(0) as i8;
    (i64::from(byte) % modulus).unsigned_abs() as u8
}
/// The block position, facing and variant (if saved) of a painting.
pub fn painting_from_nbt(tag: &Tag) -> Option<([i32; 3], u8, Option<String>)> {
    let pos = attached_block_pos(tag)?;
    let Tag::Compound(map) = tag else {
        return None;
    };
    let Decoded::Known(mut fields) = PaintingCodec::read_fields(map) else {
        return None;
    };
    PaintingCodec::finalize(&mut fields);
    Some((pos, fields.facing, fields.variant))
}

use crate::entities::ItemFrame;

/// ItemFrame.addAdditionalSaveData.
pub fn item_frame_to_nbt(
    f: &ItemFrame,
    uuid: [i32; 4],
    raw: Option<&Tag>,
    items: &crate::items::Items,
) -> Tag {
    let (lo, hi) = f.bounds();
    let base = Base {
        id: f.kind(),
        uuid,
        position: Vec3::new(
            (lo[0] + hi[0]) / 2.0,
            (lo[1] + hi[1]) / 2.0,
            (lo[2] + hi[2]) / 2.0,
        ),
        motion: raw.map_or(Vec3::ZERO, loaded_motion),
        rotation: f.entity_rotation(),
        on_ground: raw.is_some_and(|raw| flag(raw, "OnGround")),
        fall_distance: raw.map_or(0.0, |raw| ground_from_nbt(raw).1),
    };
    let mut tag = base.non_mob_tag(raw);
    // `Entity.saveWithoutId`: `CustomName` before the frame's own fields.
    if let Some(name) = &f.custom_name {
        put(&mut tag, "CustomName", name.clone());
    } else if let Tag::Compound(map) = &mut tag {
        map.remove_str("CustomName");
    }
    if let Tag::Compound(map) = &mut tag {
        let fields = ItemFrameFields {
            block_pos: Some(f.pos),
            facing: f.facing,
            rotation: f.rotation,
            drop_chance: f.drop_chance,
            invisible: f.invisible,
            fixed: f.fixed,
            item: f.item.as_ref().map(|item| item_to_nbt(item, items)),
            passthrough: PassthroughKeys::default(),
        };
        ItemFrameCodec::write_fields(&fields, map);
    }
    tag
}
/// `ItemFrame.readAdditionalSaveData`: an absent Facing defaults to Direction.DOWN.
pub fn item_frame_from_nbt(tag: &Tag) -> Option<ItemFrame> {
    let pos = hanging::attached_block_pos(tag)?;
    let Tag::Compound(map) = tag else {
        return None;
    };
    let Decoded::Known(mut fields) = ItemFrameCodec::read_fields(map) else {
        return None;
    };
    ItemFrameCodec::finalize(&mut fields);
    Some(ItemFrame {
        attachment_lifetime: Default::default(),
        pos,
        facing: fields.facing,
        glow: kind(tag).as_deref() == Some("minecraft:glow_item_frame"),
        item: fields.item.as_ref().and_then(item_from_nbt),
        rotation: fields.rotation,
        drop_chance: fields.drop_chance,
        fixed: fields.fixed,
        invisible: fields.invisible,
        check_interval: 0,
        ticks: 0,
        custom_name: tag.get("CustomName").cloned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn item_frame_keeps_loaded_motion_on_ground_and_fall_distance() {
        let tag = Tag::compound([
            ("id", string("minecraft:item_frame")),
            ("Pos", doubles(&[0.5, 64.0, 0.5])),
            ("Facing", Tag::Byte(2)),
            ("Motion", doubles(&[0.5, 20.0, -0.25])),
            ("OnGround", Tag::Byte(1)),
            ("fall_distance", Tag::Double(3.5f64.to_bits())),
        ]);
        let frame = item_frame_from_nbt(&tag).unwrap();
        let saved = item_frame_to_nbt(&frame, [1, 2, 3, 4], Some(&tag), &Default::default());
        // A component beyond 10 loads as 0, the others stay.
        assert_eq!(motion(&saved), Vec3::new(0.5, 0.0, -0.25));
        assert!(flag(&saved, "OnGround"));
        assert_eq!(float(saved.get("fall_distance")), Some(3.5));
        // A frame made in play has nothing loaded: zeros.
        let made = item_frame_to_nbt(&frame, [1, 2, 3, 4], None, &Default::default());
        assert_eq!(motion(&made), Vec3::ZERO);
        assert!(!flag(&made, "OnGround"));
        assert_eq!(float(made.get("fall_distance")), Some(0.0));
    }

    #[test]
    fn painting_keeps_loaded_motion_and_saves_zeros_when_placed() {
        let tag = Tag::compound([
            ("id", string("minecraft:painting")),
            ("Pos", doubles(&[0.5, 64.0, 0.5])),
            ("Motion", doubles(&[0.5, 20.0, -0.25])),
            ("facing", Tag::Byte(0)),
            ("block_pos", Tag::IntArray(vec![0, 64, 0])),
            ("variant", string("minecraft:kebab")),
        ]);
        let (pos, facing, variant) = painting_from_nbt(&tag).unwrap();
        let mut painting = Painting {
            attachment_lifetime: Default::default(),
            pos,
            facing,
            variant: variant.map(Into::into),
            asset: None,
            width: 1,
            height: 1,
            check_interval: 0,
            ticks: 0,
        };
        let saved = painting_to_nbt(&painting, [1, 2, 3, 4], Some(&tag));
        // A component beyond 10 loads as 0, the others stay.
        assert_eq!(motion(&saved), Vec3::new(0.5, 0.0, -0.25));
        // BlockAttachedEntity.tick only raises tickCount and checks survival, and a
        // reload keeps the compound it was saved from: neither touches the motion.
        painting.ticks = painting.ticks.saturating_add(1);
        painting.check_interval += 1;
        let reloaded = painting_to_nbt(&painting, [1, 2, 3, 4], Some(&saved));
        assert_eq!(motion(&reloaded), motion(&saved));
        // A painting placed in play has nothing loaded: zeros.
        let made = painting_to_nbt(&painting, [1, 2, 3, 4], None);
        assert_eq!(motion(&made), Vec3::ZERO);
    }
}
