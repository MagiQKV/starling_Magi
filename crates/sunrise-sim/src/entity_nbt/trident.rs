//! Thrown tridents: `AbstractArrow`, `Projectile` and `ThrownTrident` save data.
use super::projectile_fields::PassthroughKeys;
use super::{
    Base, Pickup, Tag, Vec3, flag_value, float, item_from_nbt, item_to_nbt, number, put,
    read_doubles, string, text, uuid_from_tag,
};
use crate::store::codec::{Decoded, FamilyCodec};
use sunrise_core::nbt::Compound;

/// A thrown trident as `AbstractArrow` + `ThrownTrident` save it.
pub struct TridentSave<'a> {
    pub position: Vec3,
    pub motion: Vec3,
    pub yaw: f32,
    pub pitch: f32,
    pub in_ground: bool,
    pub life: i32,
    pub shake: i32,
    pub dealt_damage: bool,
    /// `AbstractArrow::isCritArrow` (`crit` NBT boolean byte).
    pub critical: bool,
    pub pickup: Pickup,
    pub left_owner: bool,
    pub has_been_shot: bool,
    pub owner: Option<[i32; 4]>,
    pub no_gravity: bool,
    /// `Entity.onGround`: a trident moves by `setPos`, so it keeps the loaded one.
    pub on_ground: bool,
    pub fire_ticks: i32,
    /// `Entity.fallDistance`.
    pub fall_distance: f64,
    /// `AbstractArrow.soundEvent`: the sound of its next block hit.
    pub sound_event: &'a str,
    pub item: &'a crate::items::ItemStack,
}
/// `ThrownTrident.getDefaultHitGroundSoundEvent`, a new or loaded trident's
/// `soundEvent` until its first block hit.
pub const TRIDENT_HIT_GROUND: &str = "minecraft:item.trident.hit_ground";

/// The trident keys the family writes, borrowed from either the live save or the loaded read.
struct FamilyView<'a> {
    life: i32,
    shake: i32,
    in_ground: bool,
    dealt_damage: bool,
    critical: bool,
    pickup: Pickup,
    left_owner: bool,
    has_been_shot: bool,
    owner: Option<[i32; 4]>,
    sound_event: &'a str,
    item: &'a crate::items::ItemStack,
}

impl<'a> FamilyView<'a> {
    fn of_save(t: &'a TridentSave<'_>) -> Self {
        Self {
            life: t.life,
            shake: t.shake,
            in_ground: t.in_ground,
            dealt_damage: t.dealt_damage,
            critical: t.critical,
            pickup: t.pickup,
            left_owner: t.left_owner,
            has_been_shot: t.has_been_shot,
            owner: t.owner,
            sound_event: t.sound_event,
            item: t.item,
        }
    }

    fn of_nbt(t: &'a TridentNbt) -> Self {
        Self {
            life: t.life,
            shake: t.shake,
            in_ground: t.in_ground,
            dealt_damage: t.dealt_damage,
            critical: t.critical,
            pickup: t.pickup,
            left_owner: t.left_owner,
            has_been_shot: t.has_been_shot,
            owner: t.owner,
            sound_event: &t.sound_event,
            item: &t.item,
        }
    }

    /// `Projectile` and `AbstractArrow.addAdditionalSaveData`, then `ThrownTrident`'s `DealtDamage`.
    fn write(&self, items: &crate::items::Items, out: &mut Compound) {
        out.remove_str("LeftOwner");
        out.remove_str("Owner");
        if self.left_owner {
            out.insert("LeftOwner".into(), Tag::Byte(1));
        }
        if let Some(owner) = self.owner {
            out.insert("Owner".into(), Tag::IntArray(owner.to_vec()));
        }
        for (key, value) in [
            ("life", Tag::Short(self.life as i16)),
            ("shake", Tag::Byte(self.shake as i8)),
            ("inGround", Tag::Byte(i8::from(self.in_ground))),
            // AbstractArrow.Pickup: 0 disallowed, 1 allowed, 2 creative only.
            ("pickup", Tag::Byte(self.pickup.byte())),
            ("damage", Tag::Double(2.0_f64.to_bits())),
            ("HasBeenShot", Tag::Byte(i8::from(self.has_been_shot))),
            ("crit", Tag::Byte(i8::from(self.critical))),
            ("PierceLevel", Tag::Byte(0)),
            ("SoundEvent", string(self.sound_event)),
            ("item", item_to_nbt(self.item, items)),
            ("DealtDamage", Tag::Byte(i8::from(self.dealt_damage))),
        ] {
            out.insert(key.into(), value);
        }
    }
}

/// `ThrownTrident.addAdditionalSaveData`, including its arrow/projectile state.
pub fn trident_to_nbt(
    t: &TridentSave,
    uuid: [i32; 4],
    raw: Option<&Tag>,
    items: &crate::items::Items,
) -> Tag {
    let mut tag = Base {
        id: "minecraft:trident",
        uuid,
        position: t.position,
        motion: t.motion,
        rotation: [t.yaw, t.pitch],
        on_ground: t.on_ground,
        fall_distance: t.fall_distance,
    }
    .tag(raw);
    // LeftOwner is omitted until true, even when the raw NBT supplied false.
    if let Tag::Compound(map) = &mut tag {
        FamilyView::of_save(t).write(items, map);
        map.insert("Fire".into(), Tag::Short(t.fire_ticks as i16));
    }
    // Entity.saveWithoutId writes NoGravity only when set.
    if t.no_gravity {
        put(&mut tag, "NoGravity", Tag::Byte(1));
    } else if let Tag::Compound(map) = &mut tag {
        map.remove_str("NoGravity");
    }
    tag
}
/// `AbstractArrow` and `Projectile.readAdditionalSaveData` for a trident.
#[derive(Clone, Debug, PartialEq)]
pub struct TridentNbt {
    pub position: Vec3,
    pub motion: Vec3,
    pub yaw: f32,
    pub pitch: f32,
    pub in_ground: bool,
    pub life: i32,
    pub shake: i32,
    pub dealt_damage: bool,
    /// `AbstractArrow::readAdditionalSaveData`: `setCritArrow(getBooleanOr("crit", false))`.
    pub critical: bool,
    pub pickup: Pickup,
    pub left_owner: bool,
    pub has_been_shot: bool,
    pub owner: Option<[i32; 4]>,
    pub no_gravity: bool,
    pub on_ground: bool,
    pub fire_ticks: i32,
    /// `Entity.load`: `getDoubleOr("fall_distance", 0.0)`.
    pub fall_distance: f64,
    /// `SoundEvent`, or the trident's default when missing or no identifier.
    pub sound_event: String,
    pub item: crate::items::ItemStack,
    pub passthrough: PassthroughKeys,
}

/// `SoundEvent` as an identifier, or the trident's default hit sound.
fn normalized_sound_event(raw: &str) -> String {
    sunrise_game_data::identifier::normalize_id(raw)
        .filter(|id| !id.ends_with(':'))
        .unwrap_or_else(|| TRIDENT_HIT_GROUND.to_owned())
}

fn default_trident_item() -> crate::items::ItemStack {
    crate::items::ItemStack::new("minecraft:trident", 1)
}

pub struct TridentCodec;

impl TridentCodec {
    /// The family writer against the caller's `Items`, so the item keeps its components.
    pub fn write_fields_with_items(
        value: &TridentNbt,
        items: &crate::items::Items,
        out: &mut Compound,
    ) {
        FamilyView::of_nbt(value).write(items, out);
        value.passthrough.write(out);
    }
}

impl FamilyCodec<TridentNbt> for TridentCodec {
    const OWNS: &'static [&'static str] = &[
        "Trident",
        "DealtDamage",
        "inBlockState",
        "life",
        "in_ground",
        "inGround",
        "shake",
        "crit",
        "damage",
        "pickup",
        "PierceLevel",
        "SoundEvent",
        "weapon",
        "Owner",
        "LeftOwner",
        "HasBeenShot",
        "item",
        "invulnerable_time",
        "Team",
    ];

    fn write_fields(value: &TridentNbt, out: &mut Compound) {
        Self::write_fields_with_items(value, &crate::items::Items::empty(), out);
    }

    fn read_fields(tag: &Compound) -> Decoded<TridentNbt> {
        let Some([x, y, z]) = read_doubles::<3>(tag.get_str("Pos")) else {
            return Decoded::Invalid;
        };
        let motion = read_doubles::<3>(tag.get_str("Motion"))
            .map_or(Vec3::ZERO, |m| Vec3::new(m[0], m[1], m[2]));
        let [yaw, pitch] = read_doubles::<2>(tag.get_str("Rotation"))
            .map_or([0.0; 2], |r| [r[0] as f32, r[1] as f32]);
        let flag = |key: &str| flag_value(tag.get_str(key), false);
        Decoded::Known(TridentNbt {
            position: Vec3::new(x, y, z),
            motion,
            yaw,
            pitch,
            in_ground: flag("inGround"),
            // `life` is the short as saved and `shake` is `getByteOr("shake", 0) & 255`.
            life: number(tag.get_str("life")).unwrap_or(0) as i16 as i32,
            shake: (number(tag.get_str("shake")).unwrap_or(0) as i8 as u8).into(),
            dealt_damage: flag("DealtDamage"),
            critical: flag("crit"),
            pickup: Pickup::from_byte(number(tag.get_str("pickup")).unwrap_or(0)),
            left_owner: flag("LeftOwner"),
            has_been_shot: flag("HasBeenShot"),
            owner: uuid_from_tag(tag.get_str("Owner")),
            no_gravity: flag("NoGravity"),
            on_ground: flag("OnGround"),
            fire_ticks: number(tag.get_str("Fire")).unwrap_or(0) as i16 as i32,
            fall_distance: float(tag.get_str("fall_distance")).unwrap_or(0.0),
            sound_event: normalized_sound_event(
                &text(tag.get_str("SoundEvent")).unwrap_or_default(),
            ),
            item: tag
                .get_str("item")
                .and_then(item_from_nbt)
                .unwrap_or_else(default_trident_item),
            passthrough: PassthroughKeys::read(tag),
        })
    }

    fn finalize(value: &mut TridentNbt) {
        value.sound_event = normalized_sound_event(&value.sound_event);
        value.shake = value.shake.clamp(0, 255);
        if value.item.count == 0 || &*value.item.item == "minecraft:air" {
            value.item = default_trident_item();
        }
    }
}

/// `ThrownTrident.readAdditionalSaveData`, including its arrow/projectile defaults.
pub fn trident_from_nbt(tag: &Tag) -> Option<TridentNbt> {
    let Tag::Compound(map) = tag else {
        return None;
    };
    let Decoded::Known(mut trident) = TridentCodec::read_fields(map) else {
        return None;
    };
    TridentCodec::finalize(&mut trident);
    Some(trident)
}
