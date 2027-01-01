//! Vanilla 26.3 entity NBT (`Entity.saveWithoutId` and the subclasses'
//! `addAdditionalSaveData`) for the entities Sunrise simulates: mobs, item
//! entities, experience orbs, arrows and falling blocks. Encoding starts from
//! the compound the entity was loaded with, when there is one, so fields
//! Sunrise does not model (variants, attributes, equipment, custom names)
//! survive a Sunrise save.
use crate::{
    entities::Painting,
    entities::arrows::Pickup,
    mobs::{Mob, MobSyncedRef, MobSyncedWork, MobType, Who},
    nbt_path::int_value,
    projectiles::{Projectile, ProjectileKind},
    save::{
        doubles, float, floats, item_from_nbt, item_to_nbt, number, put, read_doubles, text,
        uuid_from_tag, uuid_tag,
    },
    store::{
        base::{BaseFlags, EntityBase},
        synced::types::SlotComponent,
    },
};
use std::{collections::HashMap, sync::Arc};
use sunrise_core::{geometry::Vec3, nbt::JavaString};
mod boat_load;
pub use boat_load::{BoatCodec, BoatFields, boat_from_nbt};
#[path = "entities/item_nbt.rs"]
mod item_nbt;
pub use item_nbt::{item_entity_from_nbt, item_entity_to_nbt};
#[path = "entities/orb_nbt.rs"]
mod orb_nbt;
pub use orb_nbt::{orb_from_nbt, orb_to_nbt};
mod armor_stand_nbt;
pub use armor_stand_nbt::{
    ArmorStandCodec, ArmorStandFields, armor_stand_from_nbt, armor_stand_tag, armor_stand_to_nbt,
};
mod cushion_nbt;
pub use cushion_nbt::{CushionCodec, CushionFields, cushion_from_nbt, cushion_to_nbt};
mod falling_block_nbt;
pub use falling_block_nbt::{
    FallingBlockCodec, FallingBlockFields, falling_block_from_nbt, falling_block_to_nbt,
    falling_block_to_nbt_with_no_gravity,
};
mod tnt_nbt;
pub use tnt_nbt::{
    TntCodec, TntFields, set_no_gravity_tag, tnt_owner, tnt_power, tnt_to_nbt,
    tnt_to_nbt_with_no_gravity,
};
mod projectile_fields;
pub use projectile_fields::PassthroughKeys;
use projectile_fields::{load_projectile_entity_fields, put_projectile_entity_fields};
mod ai_pause;
pub use ai_pause::write_ai_paused;
mod mob_death;
mod refs;
mod saved_attributes;

use sunrise_core::nbt::{Compound, Tag};
use sunrise_world::registry::{BlockRegistry, BlockStateId};

include!("entity_nbt/common.rs");

/// One entity save in progress. The loaded compound supplies still-unmodelled
/// values, but is not the output's map: its insertion and resize history is
/// not `Entity.saveWithoutId`'s. Each writer consumes the fields it owns.
pub struct EntityTagWriter {
    saved: Compound,
    fields: Compound,
}

impl EntityTagWriter {
    pub fn new(raw: Option<&Tag>) -> Self {
        Self::from_saved(raw.cloned().unwrap_or(Tag::End))
    }

    pub fn from_saved(raw: Tag) -> Self {
        Self {
            saved: match raw {
                Tag::Compound(fields) => fields,
                _ => Compound::new(),
            },
            fields: Compound::new(),
        }
    }

    pub fn insert(&mut self, key: JavaString, value: Tag) -> Option<Tag> {
        let saved = self.saved.remove(&key);
        self.fields.insert(key, value).or(saved)
    }

    pub fn get(&self, key: &JavaString) -> Option<&Tag> {
        self.fields.get(key).or_else(|| self.saved.get(key))
    }

    pub fn get_str(&self, key: &str) -> Option<&Tag> {
        self.fields.get_str(key).or_else(|| self.saved.get_str(key))
    }

    pub fn remove(&mut self, key: &JavaString) -> Option<Tag> {
        let saved = self.saved.remove(key);
        self.fields.remove(key).or(saved)
    }

    pub fn remove_str(&mut self, key: &str) -> Option<Tag> {
        let saved = self.saved.remove_str(key);
        self.fields.remove_str(key).or(saved)
    }

    pub fn entry(&mut self, key: JavaString) -> EntityField<'_> {
        EntityField { writer: self, key }
    }

    pub fn finish(mut self) -> Tag {
        // Recursive persistence appends the live riders after this writer.
        let passengers = self.saved.remove_str("Passengers");
        self.fields.extend(self.saved);
        if let Some(passengers) = passengers {
            self.fields.insert("Passengers".into(), passengers);
        }
        Tag::Compound(self.fields)
    }

    pub fn retain(&mut self, key: &str) {
        let key = key.into();
        if let Some(value) = self.saved.remove(&key) {
            self.fields.insert(key, value);
        }
    }

    fn retain_or(&mut self, key: &str, default: impl FnOnce() -> Tag) {
        let key = key.into();
        let value = self.saved.remove(&key).unwrap_or_else(default);
        self.fields.insert(key, value);
    }

    fn flag(&mut self, key: &str, required: bool) {
        let key = key.into();
        let on = self
            .saved
            .remove(&key)
            .as_ref()
            .and_then(int_value)
            .is_some_and(|value| value as i8 != 0);
        if on || required {
            self.fields.insert(key, Tag::Byte(i8::from(on)));
        }
    }
}

pub struct EntityField<'a> {
    writer: &'a mut EntityTagWriter,
    key: JavaString,
}

impl<'a> EntityField<'a> {
    pub fn or_insert(self, value: Tag) -> &'a mut Tag {
        self.or_insert_with(|| value)
    }

    pub fn or_insert_with(self, make: impl FnOnce() -> Tag) -> &'a mut Tag {
        let saved = self.writer.saved.remove(&self.key);
        self.writer
            .fields
            .entry(self.key)
            .or_insert_with(|| saved.unwrap_or_else(make))
    }
}

/// Live movement fields written by `Entity.saveWithoutId`.
pub struct Base<'a> {
    pub id: &'a str,
    pub uuid: [i32; 4],
    pub position: Vec3,
    pub motion: Vec3,
    pub rotation: [f32; 2],
    pub on_ground: bool,
    pub fall_distance: f64,
}
impl Base<'_> {
    pub fn write(&self, out: &mut EntityTagWriter, include_id: bool) {
        if include_id {
            // Entity.saveAsPassenger writes the type before saveWithoutId.
            out.insert("id".into(), string(self.id));
        } else {
            out.remove(&"id".into());
        }
        out.insert(
            "Pos".into(),
            doubles(&[self.position.x, self.position.y, self.position.z]),
        );
        out.insert(
            "Motion".into(),
            doubles(&[self.motion.x, self.motion.y, self.motion.z]),
        );
        out.insert("Rotation".into(), floats(&self.rotation));
        out.insert(
            "fall_distance".into(),
            Tag::Double(self.fall_distance.to_bits()),
        );
        out.retain_or("Fire", || Tag::Short(0));
        out.retain_or("Air", || Tag::Short(300));
        out.insert("OnGround".into(), Tag::Byte(i8::from(self.on_ground)));
        out.flag("Invulnerable", true);
        out.retain_or("PortalCooldown", || Tag::Int(0));
        out.retain("invulnerable_time");
        out.insert("UUID".into(), Tag::IntArray(self.uuid.to_vec()));
        out.retain("CustomName");
        out.flag("CustomNameVisible", false);
        out.flag("Silent", false);
        out.flag("NoGravity", false);
        out.flag("Glowing", false);
        out.retain("TicksFrozen");
        out.flag("HasVisualFire", false);
        if matches!(out.saved.get_str("Tags"), Some(Tag::List(tags)) if tags.is_empty()) {
            out.remove(&"Tags".into());
        }
        out.retain("Tags");
        out.retain("data");
    }

    fn tag(&self, raw: Option<&Tag>) -> Tag {
        let mut out = EntityTagWriter::new(raw);
        self.write(&mut out, true);
        out.finish()
    }

    /// Preserve Entity data without flags owned by Mob's save writer.
    fn non_mob_tag(&self, raw: Option<&Tag>) -> Tag {
        let mut out = EntityTagWriter::new(raw);
        self.write(&mut out, true);
        out.remove(&"NoAI".into());
        out.remove(&"PersistenceRequired".into());
        out.finish()
    }
}

/// Write an ordered tree of passenger saves, omitting a rider's subtree when its
/// own save is unavailable. Build it bottom-up without recursing through rides.
pub fn write_passenger_tree<C>(
    cx: &mut C,
    tag: &mut Tag,
    id: u32,
    passengers: impl Fn(&C, u32) -> Vec<u32>,
    mut own_nbt: impl FnMut(&mut C, u32) -> Option<Tag>,
) {
    // Leave room for the enclosing save and the entity's own data.
    const SAVE_NESTING_MARGIN: usize = 64;
    const ROOT: usize = usize::MAX;
    let mut nodes: Vec<(usize, Tag)> = Vec::new();
    let mut pending: Vec<(usize, u32)> = passengers(cx, id)
        .into_iter()
        .rev()
        .map(|rider| (ROOT, rider))
        .collect();
    // Nesting of each node under `tag`: one compound and one list per level.
    let mut levels: Vec<usize> = Vec::new();
    while let Some((parent, rider)) = pending.pop() {
        let level = if parent == ROOT {
            1
        } else {
            levels[parent] + 1
        };
        // The disk writer's own recursion guard: past it no tree can be written, so a chain
        // this deep is cut here and said so, never built (its drop would recurse as deep).
        if level * 2 + SAVE_NESTING_MARGIN > sunrise_core::nbt::DISK_WRITE_NESTING_GUARD {
            log::error!("entity {rider}: passenger chain deeper than {level} riders is not saved");
            continue;
        }
        let Some(own) = own_nbt(cx, rider) else {
            continue;
        };
        let node = nodes.len();
        levels.push(level);
        nodes.push((parent, own));
        pending.extend(
            passengers(cx, rider)
                .into_iter()
                .rev()
                .map(|child| (node, child)),
        );
    }
    let mut attached: Vec<Vec<Tag>> = (0..=nodes.len()).map(|_| Vec::new()).collect();
    for (node, (parent, mut own)) in nodes.into_iter().enumerate().rev() {
        let mut children = std::mem::take(&mut attached[node]);
        children.reverse();
        add_passengers(&mut own, children);
        let slot = if parent == ROOT {
            attached.len() - 1
        } else {
            parent
        };
        attached[slot].push(own);
    }
    let mut riders = attached.pop().unwrap_or_default();
    riders.reverse();
    add_passengers(tag, riders);
}

/// `riders` under `tag`'s `Passengers`, after the passengers it kept from
/// loading (`Entity.saveWithoutId`).
pub fn add_passengers(tag: &mut Tag, riders: Vec<Tag>) {
    if let Tag::Compound(c) = tag {
        let mut list = match c.get_str("Passengers") {
            Some(Tag::List(l)) => l.clone(),
            _ => Vec::new(),
        };
        list.extend(riders);
        if list.is_empty() {
            c.remove_str("Passengers");
        } else {
            c.insert("Passengers".into(), Tag::List(list));
        }
    }
}

/// `Entity.saveWithoutId`'s common fields for entities Sunrise keeps as raw
/// compounds: each one is inserted only when the loaded compound has no value
/// for it, so explicit values survive.
pub fn fill_common_defaults(tag: &mut Tag) {
    let Tag::Compound(map) = tag else {
        return;
    };
    for (key, value) in [
        ("Motion", doubles(&[0.0, 0.0, 0.0])),
        ("OnGround", Tag::Byte(0)),
        ("fall_distance", Tag::Double(0.0f64.to_bits())),
        ("Air", Tag::Short(300)),
        ("Invulnerable", Tag::Byte(0)),
        ("PortalCooldown", Tag::Int(0)),
    ] {
        map.entry(key.into()).or_insert(value);
    }
}

/// The mobs that save `Age` and `AgeLocked`.
fn saves_age(s: crate::mobs::Species) -> bool {
    use crate::mobs::{Species, finalize::ageable, species::can_be_a_baby};
    s == Species::Tadpole || (ageable(s) && can_be_a_baby(s))
}
/// `LivingEntity` + `Mob` (+ `AgeableMob`, creeper and skeleton specifics).
/// The mobs whose class extends vanilla's `Animal` (and so save `InLove`):
/// not allays, villagers, golems, dolphins or fish.
fn is_animal(id: &str) -> bool {
    matches!(
        id.strip_prefix("minecraft:").unwrap_or(id),
        "pig"
            | "cow"
            | "mooshroom"
            | "sheep"
            | "chicken"
            | "rabbit"
            | "horse"
            | "donkey"
            | "mule"
            | "zombie_horse"
            | "skeleton_horse"
            | "llama"
            | "trader_llama"
            | "goat"
            | "panda"
            | "polar_bear"
            | "fox"
            | "wolf"
            | "cat"
            | "ocelot"
            | "parrot"
            | "bee"
            | "turtle"
            | "armadillo"
            | "frog"
            | "axolotl"
            | "hoglin"
            | "strider"
            | "camel"
            | "camel_husk"
            | "sniffer"
            | "happy_ghast"
            | "nautilus"
            | "zombie_nautilus"
    )
}
use crate::mobs::persistent_anger;
/// The single player's UUID (`offline_uuid("Player")`): the entity the
/// neutral mobs are angry at.
pub(crate) fn player_uuid() -> [i32; 4] {
    let u = sunrise_protocol::crypto::offline_uuid("Player");
    [
        (u >> 96) as u32 as i32,
        (u >> 64) as u32 as i32,
        (u >> 32) as u32 as i32,
        u as u32 as i32,
    ]
}
/// UUID a save writes for a reference to `who`, returning `None` when a mob is no longer in the level.
pub fn who_uuid(who: Who, uuid_of: &mut impl FnMut(u32) -> Option<[i32; 4]>) -> Option<[i32; 4]> {
    match who {
        Who::Player => Some(player_uuid()),
        Who::Mob(id) => uuid_of(id),
    }
}
/// Replace every reference to the player `old` in a saved entity with `new`. Older
/// Sunrise worlds named their single player by the offline UUID (`Owner` on tamed
/// animals and horses, a projectile's `Owner` and an item's `Thrower`, a fox's
/// `Trusted`, `angry_at`, a leash's `UUID`); when such a world opens under the
/// account (`lan::playerdata::migrate_owner`), a chunk's entities are rewritten as
/// they load, and their next save keeps the account's UUID. A reference is the
/// player's four ints, wherever the entity keeps it; an entity's own `UUID` never
/// names the player.
pub fn migrate_player_uuid(tag: &mut Tag, old: [i32; 4], new: [i32; 4]) {
    if old == new {
        return;
    }
    match tag {
        Tag::IntArray(uuid) if uuid.as_slice() == old.as_slice() => uuid.copy_from_slice(&new),
        Tag::List(list) => {
            for tag in list {
                migrate_player_uuid(tag, old, new);
            }
        }
        Tag::Compound(map) => {
            map.for_each_mut(|_, tag| {
                migrate_player_uuid(tag, old, new);
            });
        }
        _ => {}
    }
}
/// `AngerManagement.SUSPECT_ANGER_PAIR`: one suspect's UUID and how angry the
/// warden is at it.
fn suspect_anger(uuid: [i32; 4], anger: i32) -> Tag {
    Tag::compound([
        ("uuid", Tag::IntArray(uuid.to_vec())),
        ("anger", Tag::Int(anger)),
    ])
}
/// `AngerManagement.codec`: `SUSPECT_ANGER_PAIR.listOf()` under `suspects`, in
/// the order `createUuidAngerPairs` builds it - the suspects that are in the
/// level, by the UUID each entity has, then the ones that are not, which are
/// already UUIDs. Nothing else is stored: the highest anger, the conversion
/// delay and the `NeutralMob` anger times are runtime only. An anger with no
/// suspect at all writes no `suspects` key, `lenientOptionalFieldOf`'s default.
fn warden_anger_to_nbt(
    anger: &crate::mobs::warden::AngerManagement,
    uuid_of: &mut impl FnMut(u32) -> Option<[i32; 4]>,
) -> Tag {
    let loaded = anger.suspects().iter().filter_map(|who| {
        // A player suspect by the UUID its anger recorded (#486).
        let uuid = match who {
            Who::Player => anger.player_uuid()?,
            Who::Mob(_) => who_uuid(*who, uuid_of)?,
        };
        Some(suspect_anger(uuid, anger.anger_of(*who)))
    });
    let away = anger
        .unloaded()
        .map(|(uuid, anger)| suspect_anger(uuid, anger));
    let pairs: Vec<Tag> = loaded.chain(away).collect();
    if pairs.is_empty() {
        Tag::compound(Vec::<(&str, Tag)>::new())
    } else {
        Tag::compound([("suspects", Tag::List(pairs))])
    }
}
/// [`warden_anger_to_nbt`] read back: every pair goes into the UUID map, where
/// the anger ticks resolve the ones whose entity is in the level again. A pair
/// with no four-int UUID or a negative anger drops the whole list, as
/// `lenientOptionalFieldOf` does with a value that does not decode.
fn warden_anger_from_nbt(tag: &Tag) -> Vec<([i32; 4], i32)> {
    let Some(Tag::List(pairs)) = tag.get("suspects") else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(pairs.len());
    for pair in pairs {
        let (Some(uuid), Some(anger)) =
            (uuid_from_tag(pair.get("uuid")), number(pair.get("anger")))
        else {
            return Vec::new();
        };
        let Ok(anger) = i32::try_from(anger) else {
            return Vec::new();
        };
        if anger < 0 {
            return Vec::new();
        }
        out.push((uuid, anger));
    }
    out
}
/// `ResolvableProfile.CODEC`: the name, id and properties of a profile, then the
/// skin's texture ids and model (`PlayerSkin.Patch`: "texture", "cape", "elytra", "model").
fn profile_nbt(p: &sunrise_protocol::entity_data::Profile) -> Tag {
    let mut entries: Vec<(&'static str, Tag)> = Vec::new();
    if let Some(name) = &p.name {
        entries.push(("name", string(name)));
    }
    if let Some(id) = p.uuid {
        entries.push((
            "id",
            Tag::IntArray(vec![
                (id >> 96) as i32,
                (id >> 64) as i32,
                (id >> 32) as i32,
                id as i32,
            ]),
        ));
    }
    if !p.properties.is_empty() {
        let properties = p
            .properties
            .iter()
            .map(|property| {
                let mut entries: Vec<(&'static str, Tag)> = vec![
                    ("name", string(&property.name)),
                    ("value", string(&property.value)),
                ];
                if let Some(signature) = &property.signature {
                    entries.push(("signature", string(signature)));
                }
                Tag::compound(entries)
            })
            .collect();
        entries.push(("properties", Tag::List(properties)));
    }
    for (key, texture) in [
        ("texture", &p.body),
        ("cape", &p.cape),
        ("elytra", &p.elytra),
    ] {
        if let Some(texture) = texture {
            entries.push((key, string(texture)));
        }
    }
    if let Some(slim) = p.slim {
        entries.push(("model", string(if slim { "slim" } else { "wide" })));
    }
    Tag::compound(entries)
}
/// `ResolvableProfile.CODEC` read back: the compound `profile_nbt` writes, or a
/// bare player name (`Codec.withAlternative(FULL_CODEC, PLAYER_NAME, ...)`).
fn profile_from_nbt(tag: &Tag) -> Option<sunrise_protocol::entity_data::Profile> {
    if let Tag::String(name) = tag {
        return Some(sunrise_protocol::entity_data::Profile {
            name: Some(name.to_string_lossy()),
            uuid: None,
            properties: Vec::new(),
            body: None,
            cape: None,
            elytra: None,
            slim: None,
        });
    }
    let property = |name: String, value: &Tag, signature: Option<String>| match value {
        Tag::String(v) => Some(sunrise_core::profile::AccountProperty {
            name,
            value: v.to_string_lossy(),
            signature,
        }),
        _ => None,
    };
    let properties: Vec<sunrise_core::profile::AccountProperty> = match tag.get("properties") {
        // `ExtraCodecs.PROPERTY_MAP`: a list of properties ...
        Some(Tag::List(list)) => list
            .iter()
            .filter_map(|p| {
                let name = match p.get("name")? {
                    Tag::String(s) => s.to_string_lossy(),
                    _ => return None,
                };
                let signature = match p.get("signature") {
                    Some(Tag::String(s)) => Some(s.to_string_lossy()),
                    _ => None,
                };
                property(name, p.get("value")?, signature)
            })
            .collect(),
        // ... or a map from a name to its values.
        Some(Tag::Compound(map)) => map
            .iter()
            .flat_map(|(name, values)| match values {
                Tag::List(values) => values
                    .iter()
                    .filter_map(|v| property(name.to_string_lossy(), v, None))
                    .collect::<Vec<_>>(),
                _ => Vec::new(),
            })
            .collect(),
        _ => Vec::new(),
    };
    let text = |key: &str| match tag.get(key) {
        Some(Tag::String(s)) => Some(s.to_string_lossy()),
        _ => None,
    };
    Some(sunrise_protocol::entity_data::Profile {
        name: text("name"),
        uuid: uuid_from_tag(tag.get("id")).map(|a| {
            a.iter()
                .fold(0u128, |u, &x| (u << 32) | u128::from(x as u32))
        }),
        properties,
        body: text("texture"),
        cape: text("cape"),
        elytra: text("elytra"),
        slim: text("model").map(|model| model == "slim"),
    })
}
/// `ConversionTracker.addAdditionalSaveData`: vanilla's conversion time, -1
/// while the mob is not converting. `counter2` is that time plus one while it
/// converts and 0 when it does not (see `mobs/undead.rs`).
fn conversion_time(m: &Mob) -> i32 {
    if m.extra.counter2 > 0 {
        m.extra.counter2 - 1
    } else {
        -1
    }
}
/// `BlockState.CODEC`: the block's name when the state is that block's
/// default, `{id, properties}` for any other state.
pub fn state_to_nbt(registry: &BlockRegistry, state: BlockStateId) -> Tag {
    match registry.state(state) {
        Some(s) if registry.default_state(&s.name) == Some(state) => string(&s.name),
        Some(s) => s.to_nbt(),
        None => string("minecraft:air"),
    }
}
/// `BlockState.CODEC` ([`BlockRegistry::codec_state`]): an unknown block name reads as `None`.
pub fn state_from_nbt(registry: &BlockRegistry, tag: &Tag) -> Option<BlockStateId> {
    registry.codec_state(tag)
}
/// `BlockState.isAir`: air, cave air and void air.
fn is_air(registry: &BlockRegistry, state: BlockStateId) -> bool {
    registry.state(state).is_some_and(|s| {
        matches!(
            s.name.as_str(),
            "minecraft:air" | "minecraft:cave_air" | "minecraft:void_air"
        )
    })
}
include!("entity_nbt/mob_write.rs");

const MODEL_PARTS: [&str; 7] = [
    "cape",
    "jacket",
    "left_sleeve",
    "right_sleeve",
    "left_pants_leg",
    "right_pants_leg",
    "hat",
];
const MOB_ONLY_KEYS: [&str; 10] = [
    "NoAI",
    "PersistenceRequired",
    "CanPickUpLoot",
    "LeftHanded",
    "drop_chances",
    "leash",
    "home_radius",
    "home_pos",
    "DeathLootTable",
    "DeathLootTableSeed",
];
/// The live map's instances and the loaded attributes nothing else models,
/// over the saved `attributes` list (`AttributeMap.pack`).
pub fn put_live_attributes(map: &mut Compound, live: &crate::living_attributes::LivingAttributes) {
    let mut list = match map.get_str("attributes") {
        Some(Tag::List(l)) => l.clone(),
        _ => Vec::new(),
    };
    let before = list.clone();
    live.save_into(&mut list);
    if list != before {
        map.insert("attributes".into(), Tag::List(list));
    }
}
/// `AttributeInstance.Packed` of the attributes with a base or permanent
/// modifier finalizeSpawn set (or a command or a load did), with their ids.
pub fn attribute_entries(m: &Mob) -> Vec<(String, Tag)> {
    use crate::mobs::finalize::{self, Attr, Op};
    let Some(a) = m.extra.attributes.as_deref() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for attr in Attr::ALL {
        let modifiers: Vec<Tag> = a
            .modifiers
            .iter()
            .filter(|x| x.attr == attr)
            .map(|x| {
                let op = match x.op {
                    Op::AddValue => "add_value",
                    Op::AddMultipliedBase => "add_multiplied_base",
                    Op::AddMultipliedTotal => "add_multiplied_total",
                };
                Tag::compound([
                    ("id", string(&x.id)),
                    ("amount", Tag::Double(x.amount.to_bits())),
                    ("operation", string(op)),
                ])
            })
            .collect();
        if modifiers.is_empty() && !a.bases.iter().any(|(b, _)| *b == attr) {
            continue;
        }
        let id = format!("minecraft:{}", attr.name());
        let mut entry = vec![
            ("id", string(&id)),
            ("base", Tag::Double(finalize::base_value(m, attr).to_bits())),
        ];
        if !modifiers.is_empty() {
            entry.push(("modifiers", Tag::List(modifiers)));
        }
        out.push((id, Tag::compound(entry)));
    }
    out
}
/// `AttributeMap.pack` for the attributes with a base or permanent modifier
/// finalizeSpawn set, over the saved list.
fn put_attributes(map: &mut EntityTagWriter, m: &Mob) {
    let mut list = match map.get_str("attributes") {
        Some(Tag::List(l)) => l.clone(),
        _ => Vec::new(),
    };
    if let Some(attributes) = m.extra.attributes.as_deref() {
        for attr in crate::mobs::finalize::Attr::ALL {
            if !attributes
                .modifiers
                .iter()
                .any(|modifier| modifier.attr == attr)
            {
                saved_attributes::forget_stale_modifiers(&mut list, attr);
            }
        }
    }
    for (id, entry) in attribute_entries(m) {
        match list
            .iter_mut()
            .find(|t| text(t.get("id")).as_deref() == Some(id.as_str()))
        {
            Some(t) => *t = entry,
            None => list.push(entry),
        }
    }
    map.insert("attributes".into(), Tag::List(list));
}
/// `AttributeMap.pack` of a sulfur cube's body archetype attributes: the
/// base and permanent modifiers of each instance its own map holds (the
/// archetype's transient modifiers are not saved).
fn put_sulfur_attributes(map: &mut EntityTagWriter, m: &Mob) {
    use sunrise_world::attributes::Operation;
    if m.species() != crate::mobs::Species::SulfurCube {
        return;
    }
    let Some(attributes) = m.extra.generic_attributes.as_deref() else {
        return;
    };
    let mut list = match map.get_str("attributes") {
        Some(Tag::List(l)) => l.clone(),
        _ => Vec::new(),
    };
    let mut changed = false;
    for id in crate::mobs::sulfur_cube::ARCHETYPE_ATTRIBUTES {
        let Some(instance) = attributes
            .catalog()
            .id(id)
            .and_then(|k| attributes.instance(k))
        else {
            continue;
        };
        let packed = instance.pack();
        let mut entry = vec![
            ("id", string(id)),
            ("base", Tag::Double(packed.base.to_bits())),
        ];
        if !packed.modifiers.is_empty() {
            let modifiers = packed
                .modifiers
                .iter()
                .map(|x| {
                    let op = match x.operation() {
                        Operation::AddValue => "add_value",
                        Operation::AddMultipliedBase => "add_multiplied_base",
                        Operation::AddMultipliedTotal => "add_multiplied_total",
                    };
                    Tag::compound([
                        ("id", string(x.id())),
                        ("amount", Tag::Double(x.amount().to_bits())),
                        ("operation", string(op)),
                    ])
                })
                .collect();
            entry.push(("modifiers", Tag::List(modifiers)));
        }
        let entry = Tag::compound(entry);
        match list
            .iter_mut()
            .find(|t| text(t.get("id")).as_deref() == Some(id))
        {
            Some(t) => *t = entry,
            None => list.push(entry),
        }
        changed = true;
    }
    if changed {
        map.insert("attributes".into(), Tag::List(list));
    }
}
/// `Entity.load`'s `CustomName` validation (`ComponentSerialization.CODEC`):
/// an empty string is still a custom name, whereas non-components decode to none.
pub fn valid_custom_name_tag(tag: &Tag) -> bool {
    crate::command::component::decode(tag).is_ok()
}
/// A component tag after `ComponentSerialization.CODEC` decodes and re-encodes it (a plain literal becomes a bare string); `None` when it fails to decode.
pub fn canonical_component_tag(tag: &Tag) -> Option<Tag> {
    valid_custom_name_tag(tag)
        .then(|| crate::scoreboard::component_tag(&crate::scoreboard::tag_to_json(tag)))
}
/// Decode an entity's `CustomName` tag with vanilla's component rules,
/// returning `None` when it fails `ComponentSerialization.CODEC`.
pub fn decode_custom_name_text(tag: &Tag) -> Option<crate::text::Text> {
    if !valid_custom_name_tag(tag) {
        return None;
    }
    Some(crate::scoreboard::text_from_canonical_component(
        crate::scoreboard::canonical_component(&crate::scoreboard::tag_to_json(tag)),
    ))
}
/// `DATA_CUSTOM_NAME` of a decoded `CustomName`: the component a save writes back, style included.
fn name_slot(name: &crate::text::Text) -> SlotComponent {
    SlotComponent(crate::scoreboard::component_tag(&name.component()))
}
/// Drop an invalid `CustomName` from an entity compound at the NBT boundary
/// (`Entity.load`: `input.read("CustomName", ComponentSerialization.CODEC).orElse(null)`).
pub fn sanitize_custom_name(tag: &mut Tag) {
    if let Tag::Compound(map) = tag
        && let Some(raw) = map.get_str("CustomName")
        && !valid_custom_name_tag(raw)
    {
        map.remove_str("CustomName");
    }
}
pub use sunrise_game_data::component::{name_text, validated_component};
/// `Mob.readAdditionalSaveData`: negative radii retain the live homePosition.
/// Used after the command adapter restores runtime AI, as well as fresh load.
pub fn read_mob_home(m: &mut Mob, tag: &Tag) {
    let radius = match tag.get("home_radius") {
        Some(Tag::Float(v)) => Some(f32::from_bits(*v).floor() as i32),
        Some(Tag::Double(v)) => Some(f64::from_bits(*v).floor() as i32),
        other => number(other).map(|v| v as i32),
    }
    .unwrap_or(-1);
    let pos = if radius >= 0 {
        home_block_pos(tag.get("home_pos")).unwrap_or([0; 3])
    } else {
        m.ai.home_position()
    };
    m.ai.restore_home(pos, radius);
}
/// `BlockPos.CODEC` through NbtOps.getIntStream: numeric collection entries
/// use Java Number's int conversion (floating entries truncate, unlike getIntOr above).
fn home_block_pos(tag: Option<&Tag>) -> Option<[i32; 3]> {
    match tag? {
        Tag::IntArray(v) => v.as_slice().try_into().ok(),
        Tag::ByteArray(v) if v.len() == 3 => Some([
            i32::from(v[0] as i8),
            i32::from(v[1] as i8),
            i32::from(v[2] as i8),
        ]),
        Tag::LongArray(v) if v.len() == 3 => Some([v[0] as i32, v[1] as i32, v[2] as i32]),
        Tag::List(v) if v.len() == 3 => {
            let int = |t: &Tag| match t {
                Tag::Float(v) => Some(f32::from_bits(*v) as i32),
                Tag::Double(v) => Some(f64::from_bits(*v) as i32),
                other => number(Some(other)).map(|v| v as i32),
            };
            Some([int(&v[0])?, int(&v[1])?, int(&v[2])?])
        }
        _ => None,
    }
}
mod mob_load;
pub use mob_load::{
    mob_from_nbt, mob_from_nbt_deferred, mob_from_nbt_into, mob_from_nbt_remote,
    mob_from_nbt_with_random,
};

/// `LivingEntity.readAdditionalSaveData`'s `setHealth(getFloatOr("Health", getMaxHealth()))`:
/// `Mth.clamp` to `[0, getMaxHealth()]`, the max health the loaded attributes and their
/// modifiers give (a NaN stays, as `Math.min` keeps it).
pub(crate) fn loaded_health(m: &Mob, health: Option<f64>) -> f32 {
    let max = m.attrs.max_health;
    let health = health.map_or(max, |h| h as f32);
    if health < 0.0 {
        0.0
    } else if health.is_nan() {
        health
    } else {
        health.min(max)
    }
}

include!("entity_nbt/mob_read.rs");

/// `EvokerFangs.addAdditionalSaveData`: always save the live warmup counter.
/// Known Owner UUIDs use `EntityReference.store` encoding; unresolved
/// loaded Owner data remains in the raw compound.
pub fn evoker_fangs_to_nbt(
    position: Vec3,
    motion: Vec3,
    fire_ticks: i32,
    yaw: f32,
    warmup: i32,
    owner: Option<[i32; 4]>,
    uuid: [i32; 4],
    raw: Option<&Tag>,
) -> Tag {
    let mut tag = Base {
        id: "minecraft:evoker_fangs",
        uuid,
        position,
        motion,
        rotation: [yaw, raw.map(rotation).unwrap_or([0.0; 2])[1]],
        on_ground: raw.is_some_and(|t| flag(t, "OnGround")),
        fall_distance: raw.map_or(0.0, |t| ground_from_nbt(t).1),
    }
    .tag(raw);
    put(&mut tag, "Fire", Tag::Short(fire_ticks as i16));
    put(&mut tag, "Warmup", Tag::Int(warmup));
    if let Some(owner) = owner {
        put(&mut tag, "Owner", Tag::IntArray(owner.to_vec()));
    }
    tag
}

/// The `Entity` fields a saved non-mob entity carries (`Base::tag`), for a
/// caller that writes its own kind's fields around them.
pub fn entity_base_tag(
    id: &str,
    position: Vec3,
    motion: Vec3,
    rotation: [f32; 2],
    uuid: [i32; 4],
    raw: Option<&Tag>,
) -> Tag {
    Base {
        id,
        uuid,
        position,
        motion,
        rotation,
        on_ground: raw.is_some_and(|t| flag(t, "OnGround")),
        fall_distance: raw.map_or(0.0, |t| ground_from_nbt(t).1),
    }
    .tag(raw)
}

/// `OminousItemSpawner.addAdditionalSaveData`: its item (left out when
/// empty) and `spawn_item_after_ticks`. Its tick count is the entity's
/// `tickCount`, which isn't saved: a reloaded spawner counts from 0 again.
/// It never moves or turns: it saves the Motion, Rotation, OnGround and
/// fall_distance it was loaded with (`Entity.load`).
pub fn ominous_item_spawner_to_nbt(
    item: &crate::items::ItemStack,
    position: Vec3,
    spawn_item_after: i64,
    fire_ticks: i32,
    uuid: [i32; 4],
    raw: Option<&Tag>,
    items: &crate::items::Items,
) -> Tag {
    let base = Base {
        id: "minecraft:ominous_item_spawner",
        uuid,
        position,
        motion: raw.map_or(Vec3::ZERO, loaded_motion),
        rotation: raw.map_or([0.0, 0.0], rotation),
        on_ground: raw.is_some_and(|t| flag(t, "OnGround")),
        fall_distance: float(raw.and_then(|t| t.get("fall_distance"))).unwrap_or(0.0),
    };
    let mut tag = base.tag(raw);
    // `ItemStack.CODEC` can't encode `ItemStack.EMPTY`: an empty item writes no key.
    if let Tag::Compound(map) = &mut tag {
        map.remove_str("item");
        let fields = OminousItemSpawnerFields {
            item: (&*item.item != "minecraft:air").then(|| item_to_nbt(item, items)),
            spawn_item_after_ticks: spawn_item_after,
            extras: EntityExtras::default(),
        };
        <OminousItemSpawnerCodec as crate::store::codec::FamilyCodec<_>>::write_fields(
            &fields, map,
        );
    }
    put(&mut tag, "Fire", Tag::Short(fire_ticks as i16));
    tag
}
/// `OminousItemSpawner.readAdditionalSaveData`: the item, where it floats
/// and `spawn_item_after_ticks` (0 when absent). None without an item:
/// such a spawner would spawn nothing.
pub fn ominous_item_spawner_from_nbt(tag: &Tag) -> Option<(crate::items::ItemStack, Vec3, i64)> {
    use crate::store::codec::{Decoded, FamilyCodec};
    let Tag::Compound(map) = tag else {
        return None;
    };
    let Decoded::Known(fields) = OminousItemSpawnerCodec::read_fields(map) else {
        return None;
    };
    // `readAdditionalSaveData`: `ItemStack.EMPTY` when it has none.
    let item = fields
        .item
        .as_ref()
        .and_then(item_from_nbt)
        .unwrap_or_else(|| crate::items::ItemStack::new("minecraft:air", 1));
    Some((item, position(tag)?, fields.spawn_item_after_ticks))
}

include!("entity_nbt/projectiles.rs");

mod trident;
pub use trident::{
    TRIDENT_HIT_GROUND, TridentCodec, TridentNbt, TridentSave, trident_from_nbt, trident_to_nbt,
};
mod hanging;
pub use hanging::*;

/// `FallingBlockEntity.readAdditionalSaveData`: `BlockState.CODEC`, else sand.
pub fn falling_state_from_nbt(registry: &BlockRegistry, tag: &Tag) -> Option<BlockStateId> {
    registry
        .codec_state(tag)
        .or_else(|| registry.default_state("minecraft:sand"))
}

/// `NoGravity` and `DropItem` (true when absent) of a saved falling block.
pub fn falling_block_flags(tag: &Tag) -> (bool, bool) {
    (flag(tag, "NoGravity"), flag_or(tag, "DropItem", true))
}

#[cfg(test)]
mod cushion_tests;
/// `AbstractBoat.addAdditionalSaveData` / `ContainerEntity.addChestVehicleSaveData`:
/// only chest boats own container fields; a pending table replaces `Items`.
/// Ordinary slots use `ContainerHelper.saveAllItems` through the existing item encoder.
/// `ground` is the live `OnGround` and `fall_distance` (`Entity.saveWithoutId`).
#[allow(clippy::too_many_arguments)]
pub fn boat_to_nbt(
    id: &str,
    position: Vec3,
    motion: Vec3,
    rotation: [f32; 2],
    ground: (bool, f64),
    uuid: [i32; 4],
    raw: Option<&Tag>,
    items: Option<&[Option<crate::items::ItemStack>]>,
    catalog: &crate::items::Items,
) -> Tag {
    let mut tag = Base {
        id,
        uuid,
        position,
        motion,
        rotation,
        on_ground: ground.0,
        fall_distance: ground.1,
    }
    .non_mob_tag(raw);
    if let Tag::Compound(map) = &mut tag {
        map.remove_str("Items");
        if let Some(items) = items {
            let table = crate::save::text(map.get_str("LootTable"))
                .and_then(|id| sunrise_game_data::identifier::normalize_id(&id));
            if let Some(table) = table {
                map.insert("LootTable".into(), Tag::String(table.as_str().into()));
            } else {
                map.remove_str("LootTable");
                map.remove_str("LootTableSeed");
                map.insert("Items".into(), crate::save::encode_items(items, catalog));
            }
        } else {
            map.remove_str("LootTable");
            map.remove_str("LootTableSeed");
        }
    }
    tag
}
/// A vehicle's base entity tag (minecarts, the dragon and end crystals), with
/// the live `OnGround` and `fall_distance` in `ground`.
pub fn vehicle_to_nbt(
    id: &str,
    position: Vec3,
    motion: Vec3,
    rotation: [f32; 2],
    ground: (bool, f64),
    uuid: [i32; 4],
    raw: Option<&Tag>,
) -> Tag {
    Base {
        id,
        uuid,
        position,
        motion,
        rotation,
        on_ground: ground.0,
        fall_distance: ground.1,
    }
    .tag(raw)
}
/// `Entity.load`'s `OnGround` (`getBooleanOr`: `byteValue() != 0`) and
/// `fall_distance` (`getDoubleOr`: any number's `doubleValue`), defaulting to
/// false and 0.
pub fn ground_from_nbt(tag: &Tag) -> (bool, f64) {
    (
        flag(tag, "OnGround"),
        float(tag.get("fall_distance")).unwrap_or(0.0),
    )
}

use crate::mobs::villager::professions::save::villager_data;
/// `AbstractVillager` "Offers" (`MerchantOffers.CODEC`).
pub(crate) fn put_offers(map: &mut EntityTagWriter, m: &Mob, items: &crate::items::Items) {
    let Some(t) = m.extra.trade.as_ref().filter(|t| !t.unset) else {
        return;
    };
    map.insert("Offers".into(), offers_to_nbt(&t.offers, items));
}
/// `ItemCost.CODEC`: id, count (always written) and the exact components.
fn item_cost_to_nbt(stack: &crate::items::ItemStack) -> Tag {
    // ItemCost contains an exact component predicate, not a saved stack patch.
    let mut tag = Tag::from(stack);
    if let Tag::Compound(c) = &mut tag
        && !c.contains_key(&"count".into())
    {
        c.insert("count".into(), Tag::Int(stack.count as i32));
    }
    tag
}
/// `MerchantOffers.CODEC`: `{Recipes: [...]}`, each offer without the
/// fields at their defaults.
pub fn offers_to_nbt(
    offers: &[crate::merchant::MerchantOffer],
    items: &crate::items::Items,
) -> Tag {
    let recipes = offers
        .iter()
        .map(|o| {
            let mut entries = vec![
                ("buy", item_cost_to_nbt(&o.base_cost_a.stack)),
                ("sell", item_to_nbt(&o.result, items)),
            ];
            // `MerchantOffer.CODEC` omits fields at their defaults.
            if o.uses != 0 {
                entries.push(("uses", Tag::Int(o.uses)));
            }
            if o.max_uses != 4 {
                entries.push(("maxUses", Tag::Int(o.max_uses)));
            }
            if o.price_multiplier != 0.0 {
                entries.push(("priceMultiplier", Tag::Float(o.price_multiplier.to_bits())));
            }
            if o.xp != 1 {
                entries.push(("xp", Tag::Int(o.xp)));
            }
            if !o.reward_exp {
                entries.push(("rewardExp", Tag::Byte(0)));
            }
            if o.special_price_diff != 0 {
                entries.push(("specialPrice", Tag::Int(o.special_price_diff)));
            }
            if o.demand != 0 {
                entries.push(("demand", Tag::Int(o.demand)));
            }
            if let Some(b) = &o.cost_b {
                entries.push(("buyB", item_cost_to_nbt(&b.stack)));
            }
            Tag::compound(entries)
        })
        .collect::<Vec<_>>();
    // An empty list is the field's default: left out.
    if recipes.is_empty() {
        return Tag::Compound(Compound::new());
    }
    Tag::compound([("Recipes", Tag::List(recipes))])
}
/// The offers of a `MerchantOffers.CODEC` tag.
pub fn offers_from_nbt(tag: &Tag) -> Vec<crate::merchant::MerchantOffer> {
    use crate::merchant::{ItemCost, MerchantOffer};
    let Some(Tag::List(recipes)) = tag.get("Recipes") else {
        return Vec::new();
    };
    recipes
        .iter()
        .filter_map(|r| {
            let cost = |key| {
                r.get(key)
                    .and_then(item_from_nbt)
                    .map(|stack| ItemCost { stack })
            };
            Some(MerchantOffer {
                base_cost_a: cost("buy")?,
                cost_b: cost("buyB"),
                result: r.get("sell").and_then(item_from_nbt)?,
                uses: number(r.get("uses")).unwrap_or(0) as i32,
                max_uses: number(r.get("maxUses")).unwrap_or(4) as i32,
                reward_exp: number(r.get("rewardExp")).unwrap_or(1) != 0,
                special_price_diff: number(r.get("specialPrice")).unwrap_or(0) as i32,
                demand: number(r.get("demand")).unwrap_or(0) as i32,
                price_multiplier: float(r.get("priceMultiplier")).unwrap_or(0.0) as f32,
                xp: number(r.get("xp")).unwrap_or(1) as i32,
            })
        })
        .collect()
}
/// The villager brain's `job_site`, `home` and `meeting_point` memories.
fn put_memories(map: &mut EntityTagWriter, m: &Mob) {
    let mut memories: Vec<(&str, Tag)> = [
        ("minecraft:job_site", m.extra.home),
        ("minecraft:home", m.extra.bed),
        ("minecraft:meeting_point", m.extra.meeting),
    ]
    .into_iter()
    .filter_map(|(key, p)| {
        let pos = Tag::compound([
            ("dimension", string("minecraft:overworld")),
            ("pos", Tag::IntArray(p?.to_vec())),
        ]);
        Some((key, Tag::compound([("value", pos)])))
    })
    .collect();
    crate::mobs::villager::write_memories(m, &mut memories);
    map.insert(
        "Brain".into(),
        Tag::compound([("memories", Tag::compound(memories))]),
    );
}
fn read_villager(m: &mut Mob, tag: &Tag) {
    use crate::{merchant::Trader, mobs::villager::VILLAGER_TYPES};
    if let Some(data) = tag.get("VillagerData") {
        let name = |key| text(data.get(key)).map(|s| s.trim_start_matches("minecraft:").to_owned());
        if let Some(t) = name("type").and_then(|t| VILLAGER_TYPES.iter().position(|v| *v == t)) {
            m.extra.variant = t as u8;
        }
        crate::mobs::villager::professions::save::read_identity(m, data);
        m.extra.villager_level = number(data.get("level"))
            .unwrap_or(1)
            .clamp(1, i64::from(i32::MAX)) as i32;
    }
    let memory = |key: &str| {
        tag.get("Brain")
            .and_then(|b| b.get("memories"))
            .and_then(|b| b.get(key))
            .and_then(|j| j.get("value"))
            .and_then(|v| match v.get("pos") {
                Some(Tag::IntArray(a)) if a.len() == 3 => Some([a[0], a[1], a[2]]),
                _ => None,
            })
    };
    m.extra.home = memory("minecraft:job_site");
    m.extra.bed = memory("minecraft:home");
    m.extra.meeting = memory("minecraft:meeting_point");
    if m.species() == crate::mobs::Species::Villager {
        crate::mobs::villager::read_nbt(m, tag);
    }
    if m.species() == crate::mobs::Species::WanderingTrader {
        // WanderingTrader.readAdditionalSaveData: both default to idle.
        m.extra.ints[5] = number(tag.get("DespawnDelay")).unwrap_or(0) as i32;
        m.extra.point = match tag.get("wander_target") {
            Some(Tag::IntArray(a)) if a.len() == 3 => {
                Some([f64::from(a[0]), f64::from(a[1]), f64::from(a[2])])
            }
            _ => None,
        };
    }
    let offers_tag = tag.get("Offers");
    let xp = number(tag.get("Xp")).unwrap_or(0) as i32;
    if offers_tag.is_none() && xp == 0 && tag.get("LastRestock").is_none() {
        return;
    }
    let offers = offers_tag.map(offers_from_nbt).unwrap_or_default();
    m.extra.trade = Some(Box::new(Trader {
        unset: offers_tag.is_none(),
        xp: number(tag.get("Xp")).unwrap_or(0) as i32,
        offers,
        last_restock: number(tag.get("LastRestock")).unwrap_or(0),
        restocks_today: number(tag.get("RestocksToday")).unwrap_or(0) as i32,
        check_day: 0,
    }));
}

#[cfg(test)]
mod tnt_power_tests;

#[cfg(test)]
mod spell_ticks_nbt_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entities::{ArmorStand, ItemEntity, placed::Placed};
    use crate::store::base::DEFAULT_MAX_AIR;
    use mod_api::EntityId;

    /// The test kind as the vanilla type `id`, so its synced slots are that type's.
    fn kind_as(id: &str, species: crate::mobs::Species) -> Arc<MobType> {
        let mut kind = crate::mobs::sensor_scan_tests::kind();
        let ty = Arc::make_mut(&mut kind);
        ty.id = id.into();
        ty.species = species;
        ty.type_key = mod_api::__private::entity_types::vanilla_key(id).expect("a vanilla id");
        kind
    }

    fn test_base(uuid: [i32; 4], position: Vec3) -> EntityBase {
        EntityBase::new(
            EntityId::new(1).unwrap(),
            mod_api::__private::entity_types::PIG,
            uuid,
            position,
            DEFAULT_MAX_AIR,
        )
    }

    #[test]
    fn mob_fire_vanilla_save_keeps_the_low_short() {
        use sunrise_core::nbt::{Limits, NamedTag, read_named, write_named};

        let kind = crate::mobs::sensor_scan_tests::kind();
        let types = [(kind.id.clone(), Arc::clone(&kind))].into();
        let mob = Mob::new(kind, 0.0);
        let synced = MobSyncedWork::for_mob(&mob, None);
        let mut base = test_base([1, 2, 3, 4], Vec3::ZERO);
        let raw = Tag::compound([("Fire", Tag::Int(1234))]);
        let save = |base: &EntityBase| {
            mob_to_nbt(
                &mob,
                base,
                synced.read(),
                Some(&raw),
                None,
                |_| None,
                &Default::default(),
            )
        };
        let named = |tag| NamedTag {
            name: "".into(),
            tag,
        };

        base.fire_ticks = 0;
        let zero = save(&base);
        assert_eq!(zero.get("Fire"), Some(&Tag::Short(0)));
        for (ticks, short) in [
            (160, 160_i16),
            (32_767, 32_767),
            (-32_768, -32_768),
            (32_768, -32_768),
            (40_000, -25_536),
            (-32_769, 32_767),
        ] {
            base.fire_ticks = ticks;
            let saved = save(&base);
            let expected_fire = Tag::Short(short);
            assert_eq!(saved.get("Fire"), Some(&expected_fire), "{ticks}");

            let mut expected = zero.clone();
            put(&mut expected, "Fire", expected_fire);
            let bytes = write_named(&named(saved), Limits::saved()).unwrap();
            assert_eq!(
                bytes,
                write_named(&named(expected), Limits::saved()).unwrap(),
                "{ticks}"
            );
            let restored = read_named(&bytes, Limits::saved()).unwrap().0.tag;
            assert_eq!(
                mob_from_nbt(&restored, &types, 2, None)
                    .unwrap()
                    .0
                    .fire_ticks,
                i32::from(short),
                "{ticks}",
            );
        }
    }

    /// `ItemEntity.readAdditionalSaveData` reads `Age` and `PickupDelay` with
    /// `getShortOr`: an int tag is narrowed (`IntTag.shortValue`,
    /// `(short)(value & 65535)`), so 40000 is -25536 and 65536 is 0.
    #[test]
    fn an_item_narrows_its_age_and_pickup_delay_to_a_short() {
        let load = |fields: &str| {
            let snbt =
                format!("{{Pos:[0d,0d,0d],Item:{{id:\"minecraft:stone\",count:1}},{fields}}}");
            let tag = sunrise_core::nbt::parse_snbt(&snbt).unwrap().0;
            let item = super::item_entity_from_nbt(&tag, Vec3::ZERO, 0.0).unwrap();
            (item.age, item.pickup_delay)
        };
        assert_eq!(load("Age:40000,PickupDelay:65546"), (-25536, 10));
        assert_eq!(load("Age:65536,PickupDelay:40000"), (0, -25536));
        // What vanilla writes itself reads back as it was.
        assert_eq!(load("Age:-32768s,PickupDelay:32767s"), (-32768, 32767));
        assert_eq!(load("Age:5999s,PickupDelay:10s"), (5999, 10));
        // A float or double floors first (`Mth.floor`), as `Health` does.
        assert_eq!(load("Age:-0.5f,PickupDelay:9.9d"), (-1, 9));
        // The sentinels `ItemEntity.tick` tests for (`age != -32768`: never
        // ages; `pickupDelay != 32767`: never counts down), given as ints,
        // and the ints that narrow onto them.
        assert_eq!(load("Age:-32768,PickupDelay:32767"), (-32768, 32767));
        assert_eq!(load("Age:32768,PickupDelay:98303"), (-32768, 32767));
        // `Entity.load` reads the item's `Fire` with `getShortOr` as well.
        let fire = |fields: &str| {
            let snbt =
                format!("{{Pos:[0d,0d,0d],Item:{{id:\"minecraft:stone\",count:1}},{fields}}}");
            let tag = sunrise_core::nbt::parse_snbt(&snbt).unwrap().0;
            fire_ticks_from_nbt(&tag)
        };
        assert_eq!(
            [fire("Fire:40000"), fire("Fire:60s"), fire("Age:1s")],
            [-25536, 60, 0]
        );
        // They save as the shorts vanilla writes.
        let tag = sunrise_core::nbt::parse_snbt(
            "{Pos:[0d,0d,0d],Item:{id:\"minecraft:stone\",count:1},Age:32768,PickupDelay:98303}",
        )
        .unwrap()
        .0;
        let item = super::item_entity_from_nbt(&tag, Vec3::ZERO, 0.0).unwrap();
        let saved = super::item_entity_to_nbt(
            &item,
            &test_base([1; 4], Vec3::ZERO),
            None,
            &Default::default(),
        );
        assert_eq!(saved.get("Age"), Some(&super::Tag::Short(i16::MIN)));
        assert_eq!(saved.get("PickupDelay"), Some(&super::Tag::Short(i16::MAX)));
    }

    // Added after the actual old Game proof: live mutation and a fresh absent
    // load cannot inherit a predicate from a contradictory saved compound.
    #[test]
    fn arrow_can_break_mutation_clone_and_absent_load_save_actual_state() {
        let parse = |text: &str| sunrise_core::nbt::parse_snbt(text).unwrap().0;
        let raw = parse(
            "{id:\"minecraft:arrow\",Pos:[1d,200d,1d],NoGravity:1b,marker:37,can_break:{blocks:\"minecraft:chorus_flower\"}}",
        );
        let (mut arrow, _) = super::arrow_from_nbt(&raw, None, |_| None).unwrap();
        let original = raw.get("can_break").unwrap().clone();
        assert_eq!(
            arrow.arrow.as_ref().unwrap().can_break.as_ref(),
            Some(&original)
        );
        let replacement = parse("{blocks:\"minecraft:stone\"}");
        arrow.arrow.as_mut().unwrap().can_break = Some(replacement.clone());
        let cloned = arrow.clone();
        for source in [None, Some(&raw)] {
            let saved = super::arrow_to_nbt(
                &cloned,
                &test_base([197, 0, 0, 1], Vec3::ZERO),
                None,
                None,
                source,
                &Default::default(),
            )
            .unwrap();
            assert_eq!(saved.get("can_break"), Some(&replacement));
            assert_eq!(saved.get("NoGravity"), Some(&super::Tag::Byte(1)));
        }
        arrow.arrow.as_mut().unwrap().can_break = None;
        let saved = super::arrow_to_nbt(
            &arrow,
            &test_base([197, 0, 0, 1], Vec3::ZERO),
            None,
            None,
            Some(&raw),
            &Default::default(),
        )
        .unwrap();
        assert!(saved.get("can_break").is_none());
        assert_eq!(saved.get("marker"), Some(&super::Tag::Int(37)));
        let absent = parse("{id:\"minecraft:arrow\",Pos:[1d,200d,1d]}");
        let (fresh, _) = super::arrow_from_nbt(&absent, None, |_| None).unwrap();
        assert!(fresh.arrow.as_ref().unwrap().can_break.is_none());
        assert!(
            super::arrow_to_nbt(
                &fresh,
                &test_base([197, 0, 0, 2], Vec3::ZERO),
                None,
                None,
                Some(&raw),
                &Default::default()
            )
            .unwrap()
            .get("can_break")
            .is_none()
        );
    }

    /// `EvokerFangs` extends `Entity` and never moves: `Entity.saveWithoutId`
    /// writes the `fall_distance` it loaded, and 0 for fangs a spell made.
    #[test]
    fn evoker_fangs_keep_their_loaded_fall_distance() {
        let raw = sunrise_core::nbt::parse_snbt(
            "{id:\"minecraft:evoker_fangs\",Pos:[1d,200d,1d],fall_distance:5.0d,Warmup:100}",
        )
        .unwrap()
        .0;
        let at = super::Vec3::new(1.0, 200.0, 1.0);
        let fall = |raw: Option<&super::Tag>| match super::evoker_fangs_to_nbt(
            at,
            super::Vec3::ZERO,
            0,
            0.0,
            99,
            None,
            [1; 4],
            raw,
        )
        .get("fall_distance")
        {
            Some(super::Tag::Double(bits)) => f64::from_bits(*bits),
            other => panic!("no fall_distance: {other:?}"),
        };
        assert_eq!(fall(Some(&raw)), 5.0);
        assert_eq!(fall(None), 0.0);
    }

    /// `Shulker` reads `AttachFace` as a byte before
    /// `Direction.from3DDataValue` (`abs(data % 6)`): an int is narrowed
    /// first, so 258 is byte 2, not 258 % 6 = 0, and 250 is byte -6, face 0.
    #[test]
    fn a_shulkers_attach_face_is_narrowed_to_a_byte_first() {
        let mut kind = crate::mobs::sensor_scan_tests::kind();
        let ty = Arc::make_mut(&mut kind);
        ty.id = "minecraft:shulker".into();
        ty.species = crate::mobs::Species::Shulker;
        let types = [("minecraft:shulker".into(), kind)].into();
        let face = |saved: Tag| {
            let raw = Tag::compound([
                ("id", string("minecraft:shulker")),
                ("Pos", doubles(&[4.5, 220.0, 4.5])),
                ("AttachFace", saved),
            ]);
            mob_from_nbt(&raw, &types, 1, None)
                .unwrap()
                .1
                .extra
                .variant3
        };
        assert_eq!(face(Tag::Byte(3)), 3);
        assert_eq!(face(Tag::Byte(-2)), 2);
        assert_eq!(face(Tag::Int(258)), 2);
        assert_eq!(face(Tag::Int(250)), 0);
    }
    use crate::items::ItemStack;

    /// Older worlds name their single player by the offline UUID; the migration rewrites
    /// every reference to it (owner, thrower, trusted list, anger, leash) and nothing else.
    #[test]
    fn a_players_offline_uuid_becomes_the_accounts_everywhere_in_an_entity() {
        let old = [1, 2, 3, 4];
        let new = [5, 6, 7, 8];
        let mut tag = Tag::compound([
            ("id", string("minecraft:wolf")),
            ("UUID", Tag::IntArray(vec![9, 9, 9, 9])),
            ("Owner", Tag::IntArray(old.to_vec())),
            ("Thrower", Tag::IntArray(old.to_vec())),
            ("angry_at", Tag::IntArray(old.to_vec())),
            (
                "Trusted",
                Tag::List(vec![
                    Tag::IntArray(old.to_vec()),
                    Tag::IntArray(vec![3, 3, 3, 3]),
                ]),
            ),
            (
                "leash",
                Tag::compound([("UUID", Tag::IntArray(old.to_vec()))]),
            ),
            ("Health", Tag::Float(20.0f32.to_bits())),
        ]);
        migrate_player_uuid(&mut tag, old, new);
        assert_eq!(tag.get("Owner"), Some(&Tag::IntArray(new.to_vec())));
        assert_eq!(tag.get("Thrower"), Some(&Tag::IntArray(new.to_vec())));
        assert_eq!(tag.get("angry_at"), Some(&Tag::IntArray(new.to_vec())));
        assert_eq!(
            tag.get("Trusted"),
            Some(&Tag::List(vec![
                Tag::IntArray(new.to_vec()),
                Tag::IntArray(vec![3, 3, 3, 3]),
            ]))
        );
        assert_eq!(
            tag.get("leash").and_then(|leash| leash.get("UUID")),
            Some(&Tag::IntArray(new.to_vec()))
        );
        // The entity's own UUID is not the player's.
        assert_eq!(tag.get("UUID"), Some(&Tag::IntArray(vec![9, 9, 9, 9])));
    }

    /// An entity that never moves (an `AreaEffectCloud`) saves the
    /// `fall_distance` `Entity.load` read, and 0 when it was made in play.
    #[test]
    fn a_base_tag_keeps_the_loaded_fall_distance() {
        let raw = sunrise_core::nbt::parse_snbt(
            "{id:\"minecraft:area_effect_cloud\",Pos:[1d,200d,1d],fall_distance:5.0d}",
        )
        .unwrap()
        .0;
        let fall = |raw: Option<&super::Tag>| {
            let tag = super::entity_base_tag(
                "minecraft:area_effect_cloud",
                super::Vec3::new(1.0, 200.0, 1.0),
                super::Vec3::ZERO,
                [0.0, 0.0],
                [1; 4],
                raw,
            );
            match tag.get("fall_distance") {
                Some(super::Tag::Double(bits)) => f64::from_bits(*bits),
                other => panic!("no fall_distance: {other:?}"),
            }
        };
        assert_eq!(fall(Some(&raw)), 5.0);
        assert_eq!(fall(None), 0.0);
    }

    #[test]
    fn empty_saved_tags_are_omitted_without_changing_raw_or_nonempty_tags() {
        let base = Base {
            id: "minecraft:pig",
            uuid: [328, 0, 0, 1],
            position: Vec3::new(4.5, 200.0, 4.5),
            motion: Vec3::ZERO,
            rotation: [0.0; 2],
            on_ground: false,
            fall_distance: 0.0,
        };
        let raw = |tags| {
            Tag::compound([
                ("Tags", Tag::List(tags)),
                ("PortalCooldown", Tag::Int(17)),
                ("Invulnerable", Tag::Byte(1)),
            ])
        };
        let fresh = base.tag(None);
        assert!(fresh.get("Tags").is_none());
        assert_eq!(fresh.get("PortalCooldown"), Some(&Tag::Int(0)));
        for tags in [vec![string("keep")], vec![]] {
            let raw = raw(tags.clone());
            let saved = base.tag(Some(&raw));
            assert_eq!(saved.get("PortalCooldown"), Some(&Tag::Int(17)));
            assert_eq!(saved.get("Invulnerable"), Some(&Tag::Byte(1)));
            assert_eq!(raw.get("Tags"), Some(&Tag::List(tags.clone())));
            assert_eq!(
                saved.get("Tags"),
                if tags.is_empty() {
                    None
                } else {
                    Some(Tag::List(tags))
                }
                .as_ref()
            );
        }
    }

    #[test]
    fn conversion_keeps_only_the_old_mobs_command_tags() {
        let tags = Tag::List(vec![
            Tag::String("subject".into()),
            Tag::String("quest".into()),
        ]);
        let raw = Tag::compound([
            ("id", Tag::String("minecraft:husk".into())),
            ("UUID", Tag::IntArray(vec![1, 2, 3, 4])),
            ("HuskConversionTime", Tag::Int(1)),
            ("Tags", tags.clone()),
        ]);
        let original = raw.clone();
        assert_eq!(
            conversion_tags(Some(&raw)),
            Some(Tag::compound([("Tags", tags)]))
        );
        assert_eq!(raw, original);
        assert_eq!(conversion_tags(None), None);
        assert_eq!(
            conversion_tags(Some(&Tag::compound([("Tags", Tag::List(Vec::new()))]))),
            None
        );
        assert_eq!(
            conversion_tags(Some(&Tag::Compound(Default::default()))),
            None
        );
    }

    #[test]
    fn an_ageable_mob_that_cannot_be_a_baby_saves_no_age() {
        use crate::mobs::Species;
        // AgeableMob.addAdditionalSaveData writes Age only when canBeABaby is
        // true, so every ageable class that overrides it to false writes none
        // of it: a frog and a camel husk keep no raw `Age` either.
        for (species, id) in [
            (Species::Slime, "minecraft:slime"),
            (Species::MagmaCube, "minecraft:magma_cube"),
            (Species::Frog, "minecraft:frog"),
            (Species::CamelHusk, "minecraft:camel_husk"),
            (Species::Pig, "minecraft:pig"),
        ] {
            let mut kind = crate::mobs::sensor_scan_tests::kind();
            let ty = Arc::make_mut(&mut kind);
            ty.species = species;
            ty.id = id.into();
            let mut mob = Mob::new(kind, 0.0);
            mob.extra.age = -37;
            let synced = MobSyncedWork::for_mob(&mob, None);
            let expected = (species == Species::Pig).then_some(Tag::Int(-37));
            for age in [None, Some(0), Some(-24000), Some(37)] {
                let mut raw = Tag::compound([("h228_control", Tag::Int(42))]);
                if let Some(age) = age
                    && let Tag::Compound(map) = &mut raw
                {
                    map.insert("Age".into(), Tag::Int(age));
                }
                let saved = mob_to_nbt(
                    &mob,
                    &test_base([0; 4], Vec3::ZERO),
                    synced.read(),
                    Some(&raw),
                    None,
                    |_| None,
                    &Default::default(),
                );
                assert_eq!(saved.get("Age"), expected.as_ref(), "{species:?}, {age:?}");
                assert_eq!(saved.get("h228_control"), Some(&Tag::Int(42)));
            }
            let saved = mob_to_nbt(
                &mob,
                &test_base([0; 4], Vec3::ZERO),
                synced.read(),
                None,
                None,
                |_| None,
                &Default::default(),
            );
            assert_eq!(
                saved.get("Age"),
                expected.as_ref(),
                "{species:?}, no raw tag"
            );
        }
    }

    #[test]
    fn zombie_nautilus_save_omits_ignored_age_fields() {
        use crate::mobs::Species;
        for (id, species) in [
            ("minecraft:zombie_nautilus", Species::ZombieNautilus),
            ("minecraft:nautilus", Species::Nautilus),
        ] {
            let mut kind = crate::mobs::sensor_scan_tests::kind();
            let def = Arc::make_mut(&mut kind);
            def.id = id.into();
            def.species = species;
            let mut mob = Mob::new(kind, 0.0);
            mob.extra.age = -123;
            mob.extra.forced_age = 19;
            let mut synced = MobSyncedWork::for_mob(&mob, None);
            assert!(synced.set_age_locked(true));
            let raw = Tag::compound([
                ("Age", Tag::Int(37)),
                ("ForcedAge", Tag::Int(99)),
                ("AgeLocked", Tag::Byte(0)),
                ("audit:unrelated", Tag::Int(7)),
            ]);
            for base in [None, Some(&raw)] {
                let saved = mob_to_nbt(
                    &mob,
                    &test_base([0; 4], Vec3::ZERO),
                    synced.read(),
                    base,
                    None,
                    |_| None,
                    &Default::default(),
                );
                for (key, expected) in [
                    ("Age", Tag::Int(-123)),
                    ("ForcedAge", Tag::Int(19)),
                    ("AgeLocked", Tag::Byte(1)),
                ] {
                    if species == Species::ZombieNautilus {
                        assert!(saved.get(key).is_none(), "{id}: {key}");
                    } else {
                        assert_eq!(saved.get(key), Some(&expected), "{id}: {key}");
                    }
                }
                if base.is_some() {
                    assert_eq!(saved.get("audit:unrelated"), Some(&Tag::Int(7)));
                }
            }
        }
    }

    /// `Horse.getVariant` is `Variant.byId(typeVariant & 255)` and
    /// `getMarkings` `Markings.byId((typeVariant & 0xFF00) >> 8)`; both maps
    /// are `OutOfBoundsStrategy.WRAP` (7 coats, 5 markings), so 9 is coat 2
    /// and markings 6 is 1.
    #[test]
    fn a_horses_unknown_coat_and_markings_wrap() {
        let mut kind = crate::mobs::sensor_scan_tests::kind();
        let ty = Arc::make_mut(&mut kind);
        ty.id = "minecraft:horse".into();
        ty.species = crate::mobs::Species::Horse;
        let types = [("minecraft:horse".into(), kind)].into();
        let look = |saved: i32| {
            let raw = Tag::compound([
                ("id", string("minecraft:horse")),
                ("Pos", doubles(&[4.5, 220.0, 4.5])),
                ("Variant", Tag::Int(saved)),
            ]);
            let m = mob_from_nbt(&raw, &types, 1, None).unwrap().1;
            (m.extra.variant, m.extra.variant2)
        };
        assert_eq!(look(6 | 4 << 8), (6, 4));
        assert_eq!(look(9), (2, 0));
        assert_eq!(look(6 << 8), (0, 1));
        assert_eq!(look(255 | 255 << 8), (3, 0));
        // `Horse.addAdditionalSaveData` writes the loaded int back as it was;
        // a horse whose look changed since saves the two ids.
        let saved = |loaded: i32, change: Option<u8>| {
            let raw = Tag::compound([
                ("id", string("minecraft:horse")),
                ("Pos", doubles(&[4.5, 220.0, 4.5])),
                ("Variant", Tag::Int(loaded)),
            ]);
            let (_, mut m, synced) = mob_from_nbt(&raw, &types, 1, None).unwrap();
            if let Some(coat) = change {
                m.extra.variant = coat;
            }
            number(
                mob_to_nbt(
                    &m,
                    &test_base([0; 4], Vec3::ZERO),
                    synced.read(),
                    Some(&raw),
                    None,
                    |_| None,
                    &Default::default(),
                )
                .get("Variant"),
            )
        };
        assert_eq!(saved(9, None), Some(9));
        assert_eq!(saved(6 << 8 | 0x7_0000, None), Some(6 << 8 | 0x7_0000));
        assert_eq!(saved(9, Some(5)), Some(5));
    }

    /// `LivingEntity.readAdditionalSaveData` reads `HurtTime` and `DeathTime`
    /// with `getShortOr`: an int tag is narrowed (`(short)(value & 65535)`),
    /// so 40000 is -25536 and never counts down.
    #[test]
    fn a_mob_narrows_its_hurt_and_death_time_to_a_short() {
        let kind = crate::mobs::sensor_scan_tests::kind();
        let types = [(kind.id.to_string(), kind.clone())].into();
        let load = |hurt: Tag, death: Tag| {
            let raw = Tag::compound([
                ("id", string(&kind.id)),
                ("Pos", doubles(&[4.5, 220.0, 4.5])),
                ("HurtTime", hurt),
                ("DeathTime", death),
            ]);
            let m = mob_from_nbt(&raw, &types, 1, None).unwrap().1;
            (m.hurt_time, m.death_time)
        };
        assert_eq!(load(Tag::Int(40000), Tag::Int(65546)), (-25536, 10));
        assert_eq!(load(Tag::Short(7), Tag::Short(19)), (7, 19));
    }

    /// `Axolotl.Variant.BY_ID` is `OutOfBoundsStrategy.ZERO`: an id outside
    /// 0..=4 is lucy (0). `Parrot.Variant.BY_ID` is `CLAMP`: it is the nearest
    /// end.
    #[test]
    fn an_unknown_axolotl_variant_is_lucy_and_a_parrots_is_clamped() {
        let variant = |species, id: &str, saved: i32| {
            let mut kind = crate::mobs::sensor_scan_tests::kind();
            let ty = Arc::make_mut(&mut kind);
            ty.id = id.into();
            ty.species = species;
            let types = [(id.into(), kind)].into();
            let raw = Tag::compound([
                ("id", string(id)),
                ("Pos", doubles(&[4.5, 220.0, 4.5])),
                ("Variant", Tag::Int(saved)),
            ]);
            mob_from_nbt(&raw, &types, 1, None).unwrap().1.extra.variant
        };
        let axolotl = |saved| variant(crate::mobs::Species::Axolotl, "minecraft:axolotl", saved);
        let parrot = |saved| variant(crate::mobs::Species::Parrot, "minecraft:parrot", saved);
        assert_eq!([0, 3, 4, 5, 7, -1].map(axolotl), [0, 3, 4, 0, 0, 0]);
        assert_eq!([0, 3, 4, 5, 7, -1].map(parrot), [0, 3, 4, 4, 4, 0]);
    }

    /// A mount keeps its body armour and a helmet (say
    /// `/item replace entity <horse> armor.head with minecraft:iron_helmet`)
    /// in their own slots through a save: vanilla holds both (`equipment.body`
    /// and `equipment.head`), one in each.
    #[test]
    fn a_horses_save_keeps_a_helmet_and_its_body_armour_apart() {
        let mut kind = crate::mobs::sensor_scan_tests::kind();
        let ty = Arc::make_mut(&mut kind);
        ty.id = "minecraft:horse".into();
        ty.species = crate::mobs::Species::Horse;
        let types = [("minecraft:horse".into(), kind)].into();
        let raw = Tag::compound([
            ("id", string("minecraft:horse")),
            ("Pos", doubles(&[4.5, 220.0, 4.5])),
            ("Tame", Tag::Byte(1)),
            (
                "equipment",
                Tag::compound([
                    (
                        "body",
                        Tag::compound([
                            ("id", string("minecraft:diamond_horse_armor")),
                            ("count", Tag::Int(1)),
                        ]),
                    ),
                    (
                        "head",
                        Tag::compound([
                            ("id", string("minecraft:iron_helmet")),
                            ("count", Tag::Int(1)),
                        ]),
                    ),
                ]),
            ),
        ]);
        let (_, m, synced) = mob_from_nbt(&raw, &types, 1, None).unwrap();
        assert_eq!(m.extra.body_id(), Some("minecraft:diamond_horse_armor"));
        assert_eq!(m.extra.head_id(), Some("minecraft:iron_helmet"));
        let saved = mob_to_nbt(
            &m,
            &test_base([0; 4], Vec3::ZERO),
            synced.read(),
            Some(&raw),
            None,
            |_| None,
            &Default::default(),
        );
        let eq = saved.get("equipment").unwrap();
        let id = |key: &str| {
            eq.get(key)
                .and_then(|i| text(i.get("id")))
                .unwrap_or_default()
        };
        assert_eq!(id("body"), "minecraft:diamond_horse_armor");
        assert_eq!(id("head"), "minecraft:iron_helmet");
    }

    /// `Bat.readAdditionalSaveData` sets `DATA_ID_FLAGS` to the raw `BatFlags`
    /// byte, `Bat.setResting` changes bit 0 only and `addAdditionalSaveData`
    /// writes the byte back: `6b` saves `6b`, and `-1b` saves `-2b` once the
    /// bat wakes. Saved without the loaded compound, so the bat itself keeps it.
    #[test]
    fn a_bat_saves_its_whole_flags_byte() {
        let kind = kind_as("minecraft:bat", crate::mobs::Species::Bat);
        let types = [("minecraft:bat".into(), kind)].into();
        let load = |flags: i8| {
            let raw = Tag::compound([
                ("id", string("minecraft:bat")),
                ("Pos", doubles(&[4.5, 220.0, 4.5])),
                ("BatFlags", Tag::Byte(flags)),
            ]);
            let (_, m, synced) = mob_from_nbt(&raw, &types, 1, None).unwrap();
            (m, synced)
        };
        let saved = |(m, synced): &(Mob, MobSyncedWork)| {
            mob_to_nbt(
                m,
                &test_base([0; 4], Vec3::ZERO),
                synced.read(),
                None,
                None,
                |_| None,
                &Default::default(),
            )
            .get("BatFlags")
            .cloned()
        };
        assert_eq!(saved(&load(6)), Some(Tag::Byte(6)));
        let mut m = load(-1);
        assert!(crate::mobs::bat::resting(&m.0));
        crate::mobs::bat::set_resting(&mut m.0, false);
        assert_eq!(saved(&m), Some(Tag::Byte(-2)));
    }

    /// `AbstractHorse.readAdditionalSaveData` reads `EatingHaystack` with
    /// `getBooleanOr` and `addAdditionalSaveData` writes `putBoolean(isEating())`:
    /// a horse loaded with `2b` and a llama with `-1b` save `1b`, and a mule that
    /// starts eating after loading without the key saves `1b`.
    #[test]
    fn a_horse_or_llama_saves_its_eating_state() {
        let saved = |id: &str, species, loaded: Option<i8>, eat: bool| {
            let mut kind = crate::mobs::sensor_scan_tests::kind();
            let ty = Arc::make_mut(&mut kind);
            ty.id = id.into();
            ty.species = species;
            let types = [(id.into(), kind)].into();
            let raw = Tag::compound(
                [("id", string(id)), ("Pos", doubles(&[4.5, 220.0, 4.5]))]
                    .into_iter()
                    .chain(loaded.map(|b| ("EatingHaystack", Tag::Byte(b)))),
            );
            let (_, mut m, synced) = mob_from_nbt(&raw, &types, 1, None).unwrap();
            m.extra.flag |= eat;
            mob_to_nbt(
                &m,
                &test_base([0; 4], Vec3::ZERO),
                synced.read(),
                Some(&raw),
                None,
                |_| None,
                &Default::default(),
            )
            .get("EatingHaystack")
            .cloned()
        };
        use crate::mobs::Species as S;
        let one = Some(Tag::Byte(1));
        assert_eq!(saved("minecraft:horse", S::Horse, Some(2), false), one);
        assert_eq!(saved("minecraft:llama", S::Llama, Some(-1), false), one);
        assert_eq!(saved("minecraft:mule", S::Mule, None, true), one);
        assert_eq!(
            saved("minecraft:zombie_horse", S::ZombieHorse, None, false),
            Some(Tag::Byte(0))
        );
    }

    /// A body item taken off (`/item replace entity <cube> armor.body with minecraft:air`)
    /// is not saved again from the entity's earlier save: vanilla writes `equipment.body` only
    /// while the slot holds something (#12038).
    #[test]
    fn an_emptied_body_slot_is_not_saved_from_the_earlier_nbt() {
        let mut kind = crate::mobs::sensor_scan_tests::kind();
        let ty = Arc::make_mut(&mut kind);
        ty.id = "minecraft:sulfur_cube".into();
        ty.species = crate::mobs::Species::SulfurCube;
        let types = [("minecraft:sulfur_cube".into(), kind)].into();
        let raw = Tag::compound([
            ("id", string("minecraft:sulfur_cube")),
            ("Pos", doubles(&[4.5, 220.0, 4.5])),
            (
                "equipment",
                Tag::compound([(
                    "body",
                    Tag::compound([
                        ("id", string("minecraft:oak_planks")),
                        ("count", Tag::Int(1)),
                    ]),
                )]),
            ),
        ]);
        let (_, mut m, synced) = mob_from_nbt(&raw, &types, 1, None).unwrap();
        assert_eq!(m.extra.body_id(), Some("minecraft:oak_planks"));
        m.extra.set_body_stack(None);
        let saved = mob_to_nbt(
            &m,
            &test_base([0; 4], Vec3::ZERO),
            synced.read(),
            Some(&raw),
            None,
            |_| None,
            &Default::default(),
        );
        assert!(saved.get("equipment").is_none(), "{saved:?}");
    }

    /// A wolf loads its armor (`equipment.body`) into the body slot with the
    /// durability it lost, and a helmet next to it into the head slot.
    #[test]
    fn a_wolfs_save_keeps_its_armour_and_a_helmet_apart() {
        let mut kind = crate::mobs::sensor_scan_tests::kind();
        let ty = Arc::make_mut(&mut kind);
        ty.id = "minecraft:wolf".into();
        ty.species = crate::mobs::Species::Wolf;
        let types = [("minecraft:wolf".into(), kind)].into();
        let armor = Tag::compound([
            ("id", string("minecraft:wolf_armor")),
            ("count", Tag::Int(1)),
            (
                "components",
                Tag::compound([("minecraft:damage", Tag::Int(9))]),
            ),
        ]);
        let raw = Tag::compound([
            ("id", string("minecraft:wolf")),
            ("Pos", doubles(&[4.5, 220.0, 4.5])),
            ("Owner", Tag::IntArray([0; 4].to_vec())),
            (
                "equipment",
                Tag::compound([
                    ("body", armor),
                    (
                        "head",
                        Tag::compound([
                            ("id", string("minecraft:iron_helmet")),
                            ("count", Tag::Int(1)),
                        ]),
                    ),
                ]),
            ),
        ]);
        let m = mob_from_nbt(&raw, &types, 1, None).unwrap().1;
        assert_eq!(m.extra.body_id(), Some("minecraft:wolf_armor"));
        assert_eq!(m.extra.body_damage(), 9);
        assert_eq!(m.extra.head_id(), Some("minecraft:iron_helmet"));
    }

    /// `Wolf` and `Cat` read `CollarColor` with `DyeColor.LEGACY_ID_CODEC`: a
    /// byte through `DyeColor.byId`, whose out-of-range answer is the first
    /// colour, white (`OutOfBoundsStrategy.ZERO`). Nothing wraps.
    #[test]
    fn a_collar_colour_outside_the_sixteen_reads_white() {
        for (species, id) in [
            (crate::mobs::Species::Wolf, "minecraft:wolf"),
            (crate::mobs::Species::Cat, "minecraft:cat"),
        ] {
            let mut kind = crate::mobs::sensor_scan_tests::kind();
            let ty = Arc::make_mut(&mut kind);
            ty.id = id.into();
            ty.species = species;
            let types = [(id.into(), kind)].into();
            let colour = |saved: Option<Tag>| {
                let mut fields = vec![("id", string(id)), ("Pos", doubles(&[4.5, 220.0, 4.5]))];
                fields.extend(saved.map(|c| ("CollarColor", c)));
                let m = mob_from_nbt(&Tag::compound(fields), &types, 1, None)
                    .unwrap()
                    .1;
                m.extra.color
            };
            assert_eq!(colour(Some(Tag::Byte(11))), 11, "{id}");
            assert_eq!(colour(Some(Tag::Byte(17))), 0, "{id}: not 17 & 15");
            assert_eq!(colour(Some(Tag::Byte(-1))), 0, "{id}: not 15");
            // Codec.BYTE narrows an int first: 259 is byte 3.
            assert_eq!(colour(Some(Tag::Int(259))), 3, "{id}");
            assert_eq!(colour(None), crate::mobs::tame::RED, "{id}");
        }
    }

    fn fused_creeper(fuse: Option<i16>) -> (EntityBase, Mob, MobSyncedWork, Tag) {
        let mut kind = crate::mobs::sensor_scan_tests::kind();
        let ty = Arc::make_mut(&mut kind);
        ty.id = "minecraft:creeper".into();
        ty.species = crate::mobs::Species::Creeper;
        let types = [("minecraft:creeper".into(), kind)].into();
        let mut tag = Tag::compound([
            ("id", string("minecraft:creeper")),
            ("Pos", doubles(&[4.5, 220.0, 4.5])),
            ("ignited", Tag::Byte(1)),
            ("NoAI", Tag::Byte(1)),
            ("NoGravity", Tag::Byte(1)),
        ]);
        if let (Some(fuse), Tag::Compound(c)) = (fuse, &mut tag) {
            c.insert("Fuse".into(), Tag::Short(fuse));
        }
        let (base, mob, synced) = mob_from_nbt(&tag, &types, 1, None).unwrap();
        (base, mob, synced, tag)
    }

    #[test]
    fn creeper_fuse_nbt_controls_explosion_tick_and_saves_runtime_value() {
        for (fuse, boundary) in [
            (Some(1), 1),
            (None, 30),
            (Some(40), 40),
            (Some(0), 1),
            (Some(-1), 1),
        ] {
            let (base, mut mob, mut synced, raw) = fused_creeper(fuse);
            let mut events = Vec::new();
            for tick in 1..=boundary {
                crate::mobs::hostile::creeper_tick(&mut mob, &base, &mut synced, &mut events);
                assert_eq!(
                    synced.pending_removal().is_some(),
                    tick == boundary,
                    "Fuse={fuse:?}, tick={tick}"
                );
            }
            assert_eq!(
                events
                    .iter()
                    .filter(|e| matches!(e, crate::mobs::MobEvent::Explode(..)))
                    .count(),
                1
            );
            mob.max_swell = 7;
            let saved = mob_to_nbt(
                &mob,
                &base,
                synced.read(),
                Some(&raw),
                None,
                |_| None,
                &Default::default(),
            );
            assert_eq!(saved.get("Fuse"), Some(&Tag::Short(7)));
        }
    }

    /// #11332: `Creeper.readAdditionalSaveData` reads `ExplosionRadius` as a
    /// byte (default 3), `explodeCreeper` blows with it, twice it when powered,
    /// and `addAdditionalSaveData` writes the value back as a byte.
    #[test]
    fn creeper_explosion_radius_nbt_sizes_the_blast_and_saves() {
        let blast = |mob: &mut Mob, base: &EntityBase, synced: &mut MobSyncedWork| -> f32 {
            let mut events = Vec::new();
            mob.max_swell = 1;
            crate::mobs::hostile::creeper_tick(mob, base, synced, &mut events);
            events
                .iter()
                .find_map(|e| match e {
                    crate::mobs::MobEvent::Explode(_, radius, ..) => Some(*radius),
                    _ => None,
                })
                .expect("the creeper exploded")
        };
        for (radius, powered, expected) in [
            (None, false, 3.0),
            (None, true, 6.0),
            (Some(Tag::Byte(12)), false, 12.0),
            (Some(Tag::Byte(12)), true, 24.0),
            (Some(Tag::Byte(0)), false, 0.0),
            // getByteOr takes any numeric tag, narrowed to a byte.
            (Some(Tag::Long(300)), false, 44.0),
        ] {
            let (_, template, _, raw) = fused_creeper(None);
            let mut tag = raw.clone();
            if let Tag::Compound(c) = &mut tag {
                if let Some(radius) = radius.clone() {
                    c.insert("ExplosionRadius".into(), radius);
                }
                c.insert("powered".into(), Tag::Byte(i8::from(powered)));
            }
            let types = [("minecraft:creeper".into(), template.kind.clone())].into();
            let (base, mut mob, mut synced) = mob_from_nbt(&tag, &types, 1, None).unwrap();
            let saved = mob_to_nbt(
                &mob,
                &base,
                synced.read(),
                Some(&raw),
                None,
                |_| None,
                &Default::default(),
            );
            assert_eq!(
                saved.get("ExplosionRadius"),
                Some(&Tag::Byte(expected as i8 / if powered { 2 } else { 1 })),
                "{radius:?} powered={powered}"
            );
            assert_eq!(
                blast(&mut mob, &base, &mut synced),
                expected,
                "{radius:?} powered={powered}"
            );
        }
    }

    #[test]
    fn creeper_fall_swell_uses_custom_fuse_without_a_zero_floor() {
        let mut test_level = crate::health::TestLevel::new(0);
        let level = &mut test_level.level();
        for (fuse, expected) in [(Some(1), -4), (None, 25), (Some(40), 35)] {
            let (mut base, mut mob, mut synced, _) = fused_creeper(fuse);
            mob.cause_fall_damage_from(
                &mut base,
                &mut synced,
                crate::test_resources::server_loop_context(),
                level,
                100.0,
                0.0,
                &mut Vec::new(),
            );
            assert_eq!(mob.swell, expected, "Fuse={fuse:?}");
        }
    }

    #[test]
    fn villager_level_round_trips_above_byte_range() {
        use crate::mobs::Species;
        let mut kind = crate::mobs::sensor_scan_tests::kind();
        let def = Arc::make_mut(&mut kind);
        def.id = "minecraft:villager".into();
        def.species = Species::Villager;
        let types = [("minecraft:villager".into(), kind)].into();
        let data = Tag::compound([
            ("profession", string("minecraft:farmer")),
            ("type", string("minecraft:plains")),
            ("level", Tag::Int(123456)),
        ]);
        let tag = Tag::compound([
            ("id", string("minecraft:villager")),
            ("Pos", doubles(&[0.0, 100.0, 0.0])),
            ("VillagerData", data.clone()),
        ]);
        let mob = mob_from_nbt(&tag, &types, 7, None).unwrap().1;
        assert_eq!(villager_data(&mob), data);
    }

    #[test]
    fn unresolved_villager_profession_round_trips_through_entity_nbt() {
        let mut kind = crate::mobs::sensor_scan_tests::kind();
        let def = Arc::make_mut(&mut kind);
        def.id = "minecraft:villager".into();
        def.species = crate::mobs::Species::Villager;
        let types = [("minecraft:villager".into(), kind)].into();
        let data = Tag::compound([
            ("profession", string("example:nested/engineer")),
            ("type", string("minecraft:plains")),
            ("level", Tag::Int(1)),
        ]);
        let tag = Tag::compound([
            ("id", string("minecraft:villager")),
            ("Pos", doubles(&[0.0, 100.0, 0.0])),
            ("VillagerData", data.clone()),
        ]);
        let (_, mob, synced) = mob_from_nbt(&tag, &types, 7, None).unwrap();
        assert_eq!(villager_data(&mob), data);
        assert_eq!(mob.extra.profession.index(), None);
        let saved = mob_to_nbt(
            &mob,
            &test_base([0; 4], Vec3::ZERO),
            synced.read(),
            None,
            None,
            |_| None,
            &Default::default(),
        );
        let reloaded = mob_from_nbt(&saved, &types, 8, None).unwrap().1;
        assert_eq!(villager_data(&reloaded), data);
    }

    #[test]
    fn loaded_minimum_restocks_today_wraps_only_on_a_new_day() {
        let mut kind = crate::mobs::sensor_scan_tests::kind();
        let def = Arc::make_mut(&mut kind);
        def.id = "minecraft:villager".into();
        def.species = crate::mobs::Species::Villager;
        let stack = |id| Tag::compound([("id", string(id)), ("count", Tag::Int(1))]);
        let offer = Tag::compound([
            ("buy", stack("minecraft:coal")),
            ("sell", stack("minecraft:emerald")),
            ("uses", Tag::Int(1)),
            ("demand", Tag::Int(7)),
        ]);
        let tag = Tag::compound([
            ("id", string("minecraft:villager")),
            ("Pos", doubles(&[0.0, 100.0, 0.0])),
            (
                "Offers",
                Tag::compound([("Recipes", Tag::List(vec![offer]))]),
            ),
            ("LastRestock", Tag::Long(1000)),
            ("RestocksToday", Tag::Int(i32::MIN)),
        ]);
        let types = [("minecraft:villager".into(), kind)].into();
        let mut trader = mob_from_nbt(&tag, &types, 7, None)
            .unwrap()
            .1
            .extra
            .trade
            .unwrap();

        assert!(!trader.should_restock(1001, 1));
        assert_eq!(
            (trader.last_restock, trader.restocks_today),
            (1000, i32::MIN)
        );
        // Day rollover alone triggers catch-up, with only two ticks since LastRestock.
        assert!(trader.should_restock(1002, 2));
        assert_eq!((trader.last_restock, trader.restocks_today), (1002, 0));
        // Java's 2 - MIN is negative, so catch-up does not reset uses or update demand.
        assert_eq!((trader.offers[0].uses, trader.offers[0].demand), (1, 7));
    }

    #[test]
    fn loaded_villager_command_names_follow_profession_and_custom_name() {
        use crate::mobs::Species;
        let mut kind = crate::mobs::sensor_scan_tests::kind();
        let def = Arc::make_mut(&mut kind);
        def.id = "minecraft:villager".into();
        def.species = Species::Villager;
        let types = [("minecraft:villager".into(), kind)].into();
        for (profession, key) in [
            ("none", "entity.minecraft.villager.none"),
            ("nitwit", "entity.minecraft.villager.nitwit"),
            ("cleric", "entity.minecraft.villager.cleric"),
            ("farmer", "entity.minecraft.villager.farmer"),
            ("librarian", "entity.minecraft.villager.librarian"),
        ] {
            let data = Tag::compound([
                ("profession", string(&format!("minecraft:{profession}"))),
                ("type", string("minecraft:plains")),
                ("level", Tag::Int(1)),
            ]);
            let mut tag = Tag::compound([
                ("id", string("minecraft:villager")),
                ("Pos", doubles(&[4.5, 220.0, 4.5])),
                ("NoAI", Tag::Byte(1)),
                ("VillagerData", data.clone()),
            ]);
            let (_, mob, synced) = mob_from_nbt(&tag, &types, 7, None).unwrap();
            assert_eq!(villager_data(&mob), data);
            assert_eq!(
                crate::mobs::villager::command_name(&mob, synced.read()).translation_key(),
                Some(key)
            );
            put(&mut tag, "CustomName", string("Ada"));
            let (_, named, synced) = mob_from_nbt(&tag, &types, 8, None).unwrap();
            assert_eq!(
                crate::mobs::villager::command_name(&named, synced.read()).component(),
                crate::text::Text::literal("Ada").component()
            );
        }
    }

    #[test]
    fn other_mob_command_names_keep_their_type_and_custom_name() {
        use crate::mobs::Species;
        for (id, species, key) in [
            (
                "minecraft:zombie_villager",
                Species::ZombieVillager,
                "entity.minecraft.zombie_villager",
            ),
            (
                "minecraft:wandering_trader",
                Species::WanderingTrader,
                "entity.minecraft.wandering_trader",
            ),
            ("audit:helper", Species::Pig, "entity.audit.helper"),
        ] {
            let mut kind = crate::mobs::sensor_scan_tests::kind();
            let def = Arc::make_mut(&mut kind);
            def.id = id.into();
            def.species = species;
            let mut mob = Mob::new(kind, 0.0);
            mob.extra.variant2 = 4;
            let mut synced = MobSyncedWork::for_mob(&mob, None);
            let name = |mob: &Mob, synced: &MobSyncedWork| {
                crate::mobs::villager::command_name(mob, synced.read())
            };
            assert_eq!(name(&mob, &synced).translation_key(), Some(key));
            synced.set_custom_name(Some(SlotComponent(sunrise_protocol::text::literal("Ada"))));
            assert_eq!(name(&mob, &synced).plain(), "Ada");
        }
    }

    #[test]
    fn mob_loading_accepts_default_namespace_and_preserves_custom_namespaces() {
        let cow = crate::mobs::sensor_scan_tests::kind();
        let types = [
            ("minecraft:cow".into(), cow.clone()),
            ("test:cow".into(), cow),
        ]
        .into();
        let pos = || {
            Tag::List(
                [4.5_f64, 220.0, 6.5]
                    .map(|v| Tag::Double(v.to_bits()))
                    .to_vec(),
            )
        };
        for id in ["cow", ":cow", "minecraft:cow", "test:cow"] {
            let tag = Tag::compound([("id", string(id)), ("Pos", pos()), ("NoAI", Tag::Byte(1))]);
            let (base, _, synced) = mob_from_nbt(&tag, &types, 7, None).expect(id);
            assert_eq!(base.position(), Vec3::new(4.5, 220.0, 6.5));
            assert!(synced.no_ai());
        }
        let unknown = Tag::compound([("id", string("other:cow")), ("Pos", pos())]);
        assert!(mob_from_nbt(&unknown, &types, 8, None).is_none());
    }

    /// A saved rocket and trident come back with their own Life, LifeTime,
    /// flags and position (the keys vanilla's addAdditionalSaveData writes).
    #[test]
    fn rocket_and_trident_round_trip() {
        let item = ItemStack::new("minecraft:firework_rocket", 1);
        let tag = firework_rocket_to_nbt(
            &RocketSave {
                rotation: [90.0, 10.0],
                position: Vec3::new(1.5, 70.0, -3.25),
                motion: Vec3::new(0.0, 0.5, 0.0),
                life: 7,
                lifetime: 31,
                item: &item,
                angled: true,
                owner: None,
                left_owner: false,
                on_ground: true,
                has_been_shot: false,
                fall_distance: 2.5,
            },
            [1, 2, 3, 4],
            None,
            &Default::default(),
        );
        let r = firework_rocket_from_nbt(&tag, None).unwrap();
        assert_eq!(
            (r.life, r.lifetime, r.angled, r.on_ground, r.has_been_shot),
            (7, 31, true, true, false)
        );
        assert_eq!(r.position, Vec3::new(1.5, 70.0, -3.25));
        assert_eq!(r.rotation, [90.0, 10.0]);
        // Entity.saveWithoutId/load keep the fall.
        assert_eq!(r.fall_distance, 2.5);
        let trident = ItemStack::new("minecraft:trident", 1);
        let tag = trident_to_nbt(
            &TridentSave {
                position: Vec3::new(2.0, 64.0, 2.0),
                motion: Vec3::new(0.0, -0.25, 0.0),
                yaw: 10.0,
                pitch: 20.0,
                in_ground: true,
                life: 9,
                shake: 3,
                dealt_damage: true,
                critical: true,
                pickup: Pickup::CreativeOnly,
                left_owner: true,
                has_been_shot: true,
                owner: Some([5, 6, 7, 8]),
                no_gravity: true,
                on_ground: true,
                fire_ticks: 0,
                fall_distance: 0.0,
                sound_event: TRIDENT_HIT_GROUND,
                item: &trident,
            },
            [1, 2, 3, 4],
            None,
            &Default::default(),
        );
        let t = trident_from_nbt(&tag).unwrap();
        // `Entity.saveWithoutId` writes NoGravity only when set.
        assert!(t.no_gravity);
        assert!(matches!(tag.get("NoGravity"), Some(Tag::Byte(1))));
        // Entity.load/saveWithoutId: OnGround as it was.
        assert!(t.on_ground);
        assert_eq!(tag.get("OnGround"), Some(&Tag::Byte(1)));
        assert_eq!((t.in_ground, t.life, t.shake), (true, 9, 3));
        assert_eq!((t.dealt_damage, t.pickup), (true, Pickup::CreativeOnly));
        // `AbstractArrow.addAdditionalSaveData`: `crit` is `isCritArrow()`.
        assert!(t.critical);
        assert_eq!(tag.get("crit"), Some(&Tag::Byte(1)));
        assert!(t.left_owner && t.has_been_shot);
        assert_eq!(t.owner, Some([5, 6, 7, 8]));
        assert_eq!((t.yaw, t.pitch), (10.0, 20.0));
    }

    /// The item, the spawn delay and the fields Sunrise doesn't model come
    /// back; a compound without an item is no spawner.
    #[test]
    fn ominous_item_spawner_round_trip() {
        let item = ItemStack {
            item: Arc::from("minecraft:ominous_trial_key"),
            count: 1,
            damage: 0,
            extra: None,
        };
        let raw = Tag::compound([("CustomName", string("kept"))]);
        let at = Vec3::new(10.5, 64.25, -3.5);
        let tag = ominous_item_spawner_to_nbt(
            &item,
            at,
            97,
            0,
            [1, 2, 3, 4],
            Some(&raw),
            &Default::default(),
        );
        assert_eq!(
            kind(&tag).as_deref(),
            Some("minecraft:ominous_item_spawner")
        );
        assert_eq!(uuid(&tag), Some([1, 2, 3, 4]));
        assert!(matches!(
            tag.get("spawn_item_after_ticks"),
            Some(Tag::Long(97))
        ));
        assert!(tag.get("CustomName").is_some());
        let (back, pos, after) = ominous_item_spawner_from_nbt(&tag).unwrap();
        assert_eq!(
            (back.item.as_ref(), back.count),
            ("minecraft:ominous_trial_key", 1)
        );
        assert_eq!((pos, after), (at, 97));
        assert!(ominous_item_spawner_from_nbt(&raw).is_none());
        // No item is `ItemStack.EMPTY`, which writes no key back.
        let empty = ominous_item_spawner_to_nbt(
            &crate::items::ItemStack::new("minecraft:air", 1),
            at,
            0,
            0,
            [1, 2, 3, 4],
            Some(&tag),
            &Default::default(),
        );
        assert!(empty.get("item").is_none());
        let (back, pos, after) = ominous_item_spawner_from_nbt(&empty).unwrap();
        assert_eq!((back.item.as_ref(), pos, after), ("minecraft:air", at, 0));
    }

    #[test]
    fn armor_stand_names_keep_their_formatting_across_a_save() {
        let tag = Tag::compound([
            (
                "Pos",
                Tag::List(vec![
                    Tag::Double(0.0f64.to_bits()),
                    Tag::Double(64.0f64.to_bits()),
                    Tag::Double(0.0f64.to_bits()),
                ]),
            ),
            ("CustomName", string("§6Hello")),
            ("CustomNameVisible", Tag::Byte(1)),
        ]);
        let a = armor_stand_from_nbt(&tag).unwrap().0;
        let name = a.custom_name.as_ref().unwrap();
        assert_eq!(name.plain(), "Hello");
        assert!(name.spans[0].style.color.is_some());
        assert!(a.name_visible);
        let saved = armor_stand_to_nbt(
            &a,
            &test_base([0; 4], Vec3::ZERO),
            Some(&tag),
            &Default::default(),
        );
        let restored = armor_stand_from_nbt(&saved).unwrap().0;
        assert_eq!(restored.custom_name, a.custom_name);
        assert!(restored.name_visible);
    }

    #[test]
    fn armor_stand_keeps_no_gravity_through_a_save() {
        let tag = Tag::compound([
            ("id", string("minecraft:armor_stand")),
            (
                "Pos",
                Tag::List(vec![
                    Tag::Double(0.0f64.to_bits()),
                    Tag::Double(64.0f64.to_bits()),
                    Tag::Double(0.0f64.to_bits()),
                ]),
            ),
            ("NoGravity", Tag::Byte(1)),
        ]);
        let mut a = armor_stand_from_nbt(&tag).unwrap().0;
        assert!(a.no_gravity, "summon NBT sets the flag");
        let saved = armor_stand_to_nbt(
            &a,
            &test_base([0; 4], Vec3::ZERO),
            Some(&tag),
            &Default::default(),
        );
        assert_eq!(saved.get("NoGravity"), Some(&Tag::Byte(1)));
        assert!(armor_stand_from_nbt(&saved).unwrap().0.no_gravity);
        // `data merge entity @s {NoGravity:0b}` clears it again.
        a.no_gravity = false;
        let cleared = armor_stand_to_nbt(
            &a,
            &test_base([0; 4], Vec3::ZERO),
            Some(&saved),
            &Default::default(),
        );
        assert!(cleared.get("NoGravity").is_none());
        assert!(!armor_stand_from_nbt(&cleared).unwrap().0.no_gravity);
    }

    /// `Entity.load`: a Motion component past 10 blocks a tick loads as 0,
    /// the others as saved.
    #[test]
    fn armor_stand_drops_a_motion_component_past_ten() {
        let doubles = |v: [f64; 3]| Tag::List(v.map(|d| Tag::Double(d.to_bits())).to_vec());
        let tag = Tag::compound([
            ("id", string("minecraft:armor_stand")),
            ("Pos", doubles([0.0, 64.0, 0.0])),
            ("Motion", doubles([1.0e10, -0.5, -10.5])),
        ]);
        let (_, _, motion, _, _) = armor_stand_from_nbt(&tag).unwrap();
        assert_eq!(motion, Vec3::new(0.0, -0.5, 0.0));
        let tag = Tag::compound([
            ("id", string("minecraft:armor_stand")),
            ("Pos", doubles([0.0, 64.0, 0.0])),
            ("Motion", doubles([10.0, 0.0, -10.0])),
        ]);
        let (_, _, motion, _, _) = armor_stand_from_nbt(&tag).unwrap();
        assert_eq!(motion, Vec3::new(10.0, 0.0, -10.0), "10 itself stays");
    }

    fn falling_decode_registry() -> BlockRegistry {
        BlockRegistry::from_nbt(&Tag::compound([
            ("DataVersion", Tag::Int(sunrise_world::DATA_VERSION)),
            (
                "states",
                Tag::List(
                    ["minecraft:air", "minecraft:sand", "minecraft:gravel"]
                        .into_iter()
                        .map(string)
                        .collect(),
                ),
            ),
            (
                "defaults",
                Tag::compound([
                    ("minecraft:air", Tag::Int(0)),
                    ("minecraft:sand", Tag::Int(1)),
                    ("minecraft:gravel", Tag::Int(2)),
                ]),
            ),
        ]))
        .unwrap()
    }

    fn falling_decode_input() -> Tag {
        sunrise_core::nbt::parse_snbt(
            "{Pos:[3.5d,200d,4.5d],Motion:[0d,0d,0d],Time:10,DropItem:0b,NoGravity:1b}",
        )
        .unwrap()
        .0
    }

    fn falling_decode_save(registry: &BlockRegistry, input: &Tag) -> Tag {
        let (state, pos, motion, time, distance) =
            falling_block_from_nbt(input).expect("absent BlockState is valid input");
        let actual = falling_state_from_nbt(registry, &state).unwrap();
        assert_eq!(falling_block_flags(input), (true, false));
        // Save only the decoded concrete model; no original source compound.
        let saved = falling_block_to_nbt(
            state_to_nbt(registry, actual),
            pos,
            motion,
            time,
            false,
            crate::falling_block::Damage::default(),
            distance,
            false,
            [0.0, 0.0],
            [96, 0, 0, 1],
        );
        assert_eq!(saved.get("Pos"), input.get("Pos"));
        assert_eq!(saved.get("Motion"), input.get("Motion"));
        assert_eq!(saved.get("Time"), Some(&Tag::Int(10)));
        assert_eq!(saved.get("DropItem"), Some(&Tag::Byte(0)));
        saved
    }

    #[test]
    fn falling_decode_absent_state_saves_actual_sand_without_raw() {
        let registry = falling_decode_registry();
        let saved = falling_decode_save(&registry, &falling_decode_input());
        assert_eq!(saved.get("BlockState"), Some(&string("minecraft:sand")));
    }

    #[test]
    fn falling_decode_modern_boundary_reads_only_the_current_keys() {
        let registry = falling_decode_registry();
        // `BlockStateFieldNamesFix` (5006) renamed `Name`: `BlockState.CODEC` refuses it.
        let legacy = Tag::compound([("Name", string("minecraft:gravel"))]);
        assert_eq!(state_from_nbt(&registry, &legacy), None);
        for (state, expected) in [
            (string("minecraft:sand"), "minecraft:sand"),
            (
                Tag::compound([("id", string("minecraft:gravel"))]),
                "minecraft:gravel",
            ),
            (string("minecraft:air"), "minecraft:air"),
            (legacy, "minecraft:sand"),
            (Tag::Compound(Default::default()), "minecraft:sand"),
        ] {
            let mut input = falling_decode_input();
            put(&mut input, "BlockState", state);
            let saved = falling_decode_save(&registry, &input);
            assert_eq!(saved.get("BlockState"), Some(&string(expected)));
        }
    }

    /// `StateDefinition.appendPropertyCodec`: a missing, bad or unknown property leaves the rest.
    #[test]
    fn block_state_codec_reads_each_property_alone() {
        let state = |facing: &str, half: &str| {
            Tag::compound([
                ("id", string("minecraft:oak_stairs")),
                (
                    "properties",
                    Tag::compound([("facing", string(facing)), ("half", string(half))]),
                ),
            ])
        };
        let registry = BlockRegistry::from_nbt(&Tag::compound([
            ("DataVersion", Tag::Int(sunrise_world::DATA_VERSION)),
            (
                "states",
                Tag::List(vec![
                    string("minecraft:sand"),
                    state("north", "bottom"),
                    state("north", "top"),
                    state("east", "bottom"),
                    state("east", "top"),
                ]),
            ),
            (
                "defaults",
                Tag::compound([
                    ("minecraft:sand", Tag::Int(0)),
                    ("minecraft:oak_stairs", Tag::Int(1)),
                ]),
            ),
        ]))
        .unwrap();
        let stairs = r#"id:"minecraft:oak_stairs""#;
        let read: [String; 7] = [
            format!(r#"{{{stairs},properties:{{facing:"east"}}}}"#),
            r#"{id:"oak_stairs",properties:{facing:"east",half:"top"}}"#.into(),
            format!(r#"{{{stairs},properties:{{facing:"up",half:"top"}}}}"#),
            format!(r#"{{{stairs},properties:{{facing:"east",color:"red"}}}}"#),
            format!(r#"{{{stairs},properties:{{facing:1,half:"top"}}}}"#),
            format!(r#"{{{stairs},Properties:{{facing:"east"}}}}"#),
            r#""minecraft:oak_stairs""#.into(),
        ];
        for (snbt, id) in read.iter().zip([3, 4, 2, 3, 2, 1, 1]) {
            let tag = sunrise_core::nbt::parse_snbt(snbt).unwrap().0;
            let id = Some(BlockStateId(id));
            assert_eq!(state_from_nbt(&registry, &tag), id, "{snbt}");
            assert_eq!(falling_state_from_nbt(&registry, &tag), id, "{snbt}");
        }
        let sand = Some(BlockStateId(0));
        for snbt in [
            r#"{Name:"minecraft:oak_stairs"}"#,
            r#"{id:"minecraft:missing"}"#,
        ] {
            let tag = sunrise_core::nbt::parse_snbt(snbt).unwrap().0;
            assert_eq!(state_from_nbt(&registry, &tag), None, "{snbt}");
            assert_eq!(falling_state_from_nbt(&registry, &tag), sand, "{snbt}");
        }
    }

    #[test]
    fn falling_block_round_trip_keeps_impact_distance_and_settings() {
        let state = Tag::compound([("Name", string("minecraft:damaged_anvil"))]);
        let position = Vec3::new(3.5, 100.0, -7.5);
        let velocity = Vec3::new(0.0, -1.25, 0.0);
        let damage = crate::falling_block::Damage {
            cancel_drop: true,
            ..crate::falling_block::Damage::anvil()
        };
        let tag = falling_block_to_nbt(
            state.clone(),
            position,
            velocity,
            30,
            false,
            damage,
            19.75,
            true,
            [0.0, 0.0],
            [1, 2, 3, 4],
        );
        let (loaded_state, pos, motion, age, distance) = falling_block_from_nbt(&tag).unwrap();
        assert_eq!(loaded_state, state);
        assert_eq!(
            (pos, motion, age, distance),
            (position, velocity, 30, 19.75)
        );
        assert_eq!(falling_block_flags(&tag), (false, false));
        assert_eq!(crate::falling_block::Damage::from_nbt(&tag, true), damage);
        assert_eq!(uuid(&tag), Some([1, 2, 3, 4]));
    }

    #[test]
    fn loaded_item_lifetime_counters_tick_with_signed_sentinels() {
        let root = std::env::var_os("SUNRISE_TEST_RESOURCES")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| {
                std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../../.local/sunrise-client")
                    .join(sunrise_core::VANILLA_VERSION)
            });
        if !root.join("movement-properties.nbt").exists() {
            return;
        }
        let assets = crate::assets::Assets::load(&root).unwrap();
        let registry = assets.registry;
        let facts = crate::blocks::BlockFacts::load(&root, registry).unwrap();
        let collision = crate::collisions::load(&root, registry).unwrap();
        let fluids = crate::motion::FluidResources::new(&assets, &facts).unwrap();
        let mut world =
            crate::world::World::new(registry.default_state("minecraft:air").unwrap(), 0);
        world
            .chunks
            .insert((0, 0), Arc::new(crate::chunk::Chunk::empty(0, 0)));
        let tick = |item: &mut Placed<ItemEntity>| {
            item.tick(
                &world,
                registry,
                &facts,
                &collision,
                false,
                &fluids,
                &[],
                None,
                None,
            )
        };
        let fresh = Tag::compound([
            ("id", string("minecraft:item")),
            ("Pos", doubles(&[4.5, 210.0, 4.5])),
            ("NoGravity", Tag::Byte(1)),
            (
                "Item",
                Tag::compound([("id", string("minecraft:stone")), ("count", Tag::Int(1))]),
            ),
        ]);
        for delay in [32767_i16, -1, 0, 1, 2] {
            for age in [-32768_i16, -1, 0, 5998, 5999, 6000, 32767] {
                let spawn = Vec3::new(4.5, 210.0, 4.5);
                let mut item = Placed::new(
                    item_entity_from_nbt(&fresh, spawn, 0.0).unwrap(),
                    1,
                    spawn,
                    Vec3::ZERO,
                );
                for _ in 0..3 {
                    assert!(tick(&mut item));
                }
                assert_eq!(item.age, 3);
                let mut data = item_entity_to_nbt(
                    &item,
                    &test_base([0, 0, 0, 1], Vec3::ZERO),
                    None,
                    &Default::default(),
                );
                put(&mut data, "Age", Tag::Short(age));
                put(&mut data, "PickupDelay", Tag::Short(delay));
                let mut item = Placed::new(
                    item_entity_from_nbt(&data, spawn, 0.0).unwrap(),
                    1,
                    spawn,
                    Vec3::ZERO,
                );
                let mut alive = true;
                for step in 0..=3 {
                    if step > 0 && alive {
                        alive = tick(&mut item);
                    }
                    let expected_age = if age == i16::MIN {
                        i32::from(age)
                    } else {
                        i32::from(age) + step
                    };
                    let expected_alive = step == 0 || expected_age < 6000;
                    assert_eq!(
                        alive, expected_alive,
                        "age={age}, delay={delay}, tick={step}"
                    );
                    if !alive {
                        continue;
                    }
                    let data = item_entity_to_nbt(
                        &item,
                        &test_base([0, 0, 0, 1], Vec3::ZERO),
                        None,
                        &Default::default(),
                    );
                    let expected_delay = if delay > 0 && delay != i16::MAX {
                        (i32::from(delay) - step).max(0)
                    } else {
                        i32::from(delay)
                    };
                    assert_eq!(
                        number(data.get("Age")),
                        Some(i64::from(expected_age)),
                        "age={age}, tick={step}"
                    );
                    assert_eq!(
                        number(data.get("PickupDelay")),
                        Some(i64::from(expected_delay)),
                        "age={age}, delay={delay}, tick={step}"
                    );
                }
            }
        }
        // `ItemEntity.addAdditionalSaveData` narrows `age` and `pickupDelay` with `(short)`
        // rather than clamping to 32767 (which would fabricate infinite delay) and omits
        // `Item` when empty.
        let mut wide = item_entity_from_nbt(&fresh, Vec3::ZERO, 0.0).unwrap();
        wide.age = 40000;
        wide.pickup_delay = 40000;
        let saved = item_entity_to_nbt(
            &wide,
            &test_base([1, 2, 3, 4], Vec3::ZERO),
            None,
            &Default::default(),
        );
        assert_eq!(saved.get("Age"), Some(&Tag::Short(40000_i32 as i16)));
        assert_eq!(
            saved.get("PickupDelay"),
            Some(&Tag::Short(40000_i32 as i16))
        );
        wide.stack = ItemStack::new("minecraft:air", 0);
        let saved_empty = item_entity_to_nbt(
            &wide,
            &test_base([1, 2, 3, 4], Vec3::ZERO),
            Some(&saved),
            &Default::default(),
        );
        assert_eq!(saved_empty.get("Item"), None);
    }

    #[test]
    fn item_health_uses_floor_then_short_narrowing() {
        let cases = [
            (None, 5),
            (Some(Tag::Short(5)), 5),
            (Some(Tag::Int(5)), 5),
            (Some(Tag::Long(5)), 5),
            (Some(Tag::Byte(5)), 5),
            (Some(Tag::Float((-1.5_f32).to_bits())), -2),
            (Some(Tag::Double((-1.5_f64).to_bits())), -2),
            (Some(Tag::Float(1.5_f32.to_bits())), 1),
            (Some(Tag::Double(1.5_f64.to_bits())), 1),
            (Some(Tag::Double((-40000.5_f64).to_bits())), 25535),
            (Some(Tag::Int(32767)), 32767),
            (Some(Tag::Int(32768)), -32768),
            (Some(Tag::Int(-32768)), -32768),
            (Some(Tag::Int(-32769)), 32767),
            (Some(Tag::Long(65535)), -1),
            (Some(Tag::Long(65536)), 0),
            (Some(Tag::Long(-65537)), -1),
            (Some(Tag::Long(i64::MAX)), -1),
            (Some(string("not_numeric")), 5),
            (Some(Tag::Compound(Compound::new())), 5),
        ];
        for (input, expected) in cases {
            let mut tag = Tag::compound([
                ("id", string("minecraft:item")),
                ("Pos", doubles(&[4.5, 200.0, 4.5])),
                ("NoGravity", Tag::Byte(1)),
                (
                    "Item",
                    Tag::compound([("id", string("minecraft:diamond")), ("count", Tag::Int(1))]),
                ),
            ]);
            if let Some(input) = input {
                put(&mut tag, "Health", input);
            }
            let item = item_entity_from_nbt(&tag, Vec3::ZERO, 0.0).unwrap();
            assert_eq!(item.health, expected, "input {tag:?}");
            let saved = item_entity_to_nbt(
                &item,
                &test_base([1, 2, 3, 4], Vec3::ZERO),
                None,
                &Default::default(),
            );
            assert_eq!(saved.get("Health"), Some(&Tag::Short(expected as i16)));
        }
    }

    #[test]
    fn item_numeric_uuid_codec_adopts_numeric_streams_before_save() {
        let cases = [
            (Tag::IntArray(vec![54, 1, -2, 3]), [54, 1, -2, 3]),
            (
                Tag::LongArray(vec![
                    54,
                    4_294_967_297,
                    -4_294_967_298,
                    9_007_199_254_740_993,
                ]),
                [54, 1, -2, 1],
            ),
            (
                Tag::List(vec![
                    Tag::Float(54.9_f32.to_bits()),
                    Tag::Float(1.75_f32.to_bits()),
                    Tag::Float((-2.75_f32).to_bits()),
                    Tag::Float((-0.5_f32).to_bits()),
                ]),
                [54, 1, -2, 0],
            ),
            (
                Tag::List(vec![
                    Tag::Double(54.9_f64.to_bits()),
                    Tag::Double(1.75_f64.to_bits()),
                    Tag::Double((-2.75_f64).to_bits()),
                    Tag::Double((-0.5_f64).to_bits()),
                ]),
                [54, 1, -2, 0],
            ),
            (
                Tag::List(vec![
                    Tag::Long(54),
                    Tag::Long(4_294_967_297),
                    Tag::Long(-4_294_967_298),
                    Tag::Long(9_007_199_254_740_993),
                ]),
                [54, 1, -2, 1],
            ),
            (
                Tag::ByteArray(vec![54, 1, (-2_i8) as u8, 3]),
                [54, 1, -2, 3],
            ),
            // Util.fixedSize returns a partial first-four result for overlong streams.
            (Tag::IntArray(vec![54, 1, -2, 3, 4]), [54, 1, -2, 3]),
        ];
        for field in ["Owner", "Thrower"] {
            for (value, expected) in &cases {
                let raw = Tag::compound([
                    ("Pos", doubles(&[2.5, 200.0, 2.5])),
                    (
                        "Item",
                        Tag::compound([("id", string("minecraft:stone")), ("count", Tag::Int(1))]),
                    ),
                    ("CustomName", string("kept")),
                    (field, value.clone()),
                ]);
                let mut item = item_entity_from_nbt(&raw, Vec3::ZERO, 0.0).unwrap();
                assert_eq!(
                    if field == "Owner" {
                        item.target
                    } else {
                        item.thrower
                    },
                    Some(*expected),
                    "{field}: {value:?}"
                );
                assert_eq!(
                    if field == "Owner" {
                        item.thrower
                    } else {
                        item.target
                    },
                    None
                );
                for source in [None, Some(&raw)] {
                    let saved = item_entity_to_nbt(
                        &item,
                        &test_base([54, 0, 0, 1], Vec3::ZERO),
                        source,
                        &Default::default(),
                    );
                    assert_eq!(saved.get(field), Some(&Tag::IntArray(expected.to_vec())));
                    assert_eq!(saved.get("Item").unwrap().get("count"), Some(&Tag::Int(1)));
                }
                let saved = item_entity_to_nbt(
                    &item,
                    &test_base([54, 0, 0, 1], Vec3::ZERO),
                    Some(&raw),
                    &Default::default(),
                );
                assert_eq!(saved.get("CustomName"), raw.get("CustomName"));
                item.target = None;
                item.thrower = None;
                let cleared = item_entity_to_nbt(
                    &item,
                    &test_base([54, 0, 0, 1], Vec3::ZERO),
                    Some(&saved),
                    &Default::default(),
                );
                assert!(cleared.get("Owner").is_none());
                assert!(cleared.get("Thrower").is_none());
            }
        }
    }

    #[test]
    fn item_numeric_uuid_codec_rejects_nonstreams_and_short_inputs() {
        let cases = [
            None,
            Some(string("00000036-0000-0001-ffff-fffe00000003")),
            Some(Tag::IntArray(vec![])),
            Some(Tag::IntArray(vec![54, 1, -2])),
            Some(Tag::Int(7)),
            Some(Tag::compound([("value", Tag::Int(7))])),
            Some(Tag::List(vec![
                Tag::Int(54),
                Tag::Int(1),
                Tag::Int(-2),
                string("3"),
            ])),
        ];
        for field in ["Owner", "Thrower"] {
            for value in &cases {
                let mut raw = Tag::compound([
                    ("Pos", doubles(&[2.5, 200.0, 2.5])),
                    (
                        "Item",
                        Tag::compound([("id", string("minecraft:stone")), ("count", Tag::Int(1))]),
                    ),
                ]);
                if let Some(value) = value {
                    put(&mut raw, field, value.clone());
                }
                let mut item = item_entity_from_nbt(&raw, Vec3::ZERO, 0.0).unwrap();
                assert_eq!(
                    (item.target, item.thrower),
                    (None, None),
                    "{field}: {value:?}"
                );
                for source in [None, Some(&raw)] {
                    let saved = item_entity_to_nbt(
                        &item,
                        &test_base([54, 0, 0, 1], Vec3::ZERO),
                        source,
                        &Default::default(),
                    );
                    assert!(saved.get("Owner").is_none());
                    assert!(saved.get("Thrower").is_none());
                }
                item.target = Some([54, 1, -2, 3]);
                item.thrower = Some([54, 4, 5, 6]);
                let saved = item_entity_to_nbt(
                    &item,
                    &test_base([54, 0, 0, 1], Vec3::ZERO),
                    Some(&raw),
                    &Default::default(),
                );
                assert_eq!(saved.get("Owner"), Some(&Tag::IntArray(vec![54, 1, -2, 3])));
                assert_eq!(
                    saved.get("Thrower"),
                    Some(&Tag::IntArray(vec![54, 4, 5, 6]))
                );
            }
        }
    }

    #[test]
    fn item_entities_round_trip() {
        let at = Vec3::new(100.5, 64.0, -31.5);
        let mut e = ItemEntity::new(
            ItemStack {
                item: Arc::from("minecraft:diamond_pickaxe"),
                count: 1,
                damage: 5,
                extra: None,
            },
            at,
            0.0,
        );
        e.health = 2;
        e.thrower = Some([5, 6, 7, 8]);
        e.ground = sunrise_world::ground_support::GroundState::from_ground_flag(true);
        e.age = 120;
        e.pickup_delay = 10;
        let mut base = test_base([1, 2, 3, 4], at);
        base.velocity = Vec3::new(0.0, -0.04, 0.0);
        base.fall_distance = 2.5;
        let tag = item_entity_to_nbt(&e, &base, None, &Default::default());
        assert_eq!(kind(&tag).as_deref(), Some("minecraft:item"));
        assert_eq!(uuid(&tag), Some([1, 2, 3, 4]));
        let back = item_entity_from_nbt(&tag, at, 0.0).unwrap();
        assert_eq!(back.stack.damage, 5);
        assert_eq!(back.health, 2);
        assert_eq!(
            (back.age, back.pickup_delay, back.ground.on_ground),
            (120, 10, true)
        );
        assert_eq!(position(&tag), Some(at));
        assert_eq!(
            tag.get("fall_distance"),
            Some(&Tag::Double(2.5f64.to_bits()))
        );
        assert_eq!(back.thrower, e.thrower);
        let mut cleared = back;
        cleared.thrower = None;
        let cleared = item_entity_to_nbt(&cleared, &base, Some(&tag), &Default::default());
        assert!(cleared.get("Thrower").is_none());
    }
    #[test]
    fn item_lifespan_nbt_round_trip_omits_default_and_preserves_extended() {
        let mut e = ItemEntity::new(
            ItemStack::new("minecraft:stone", 1),
            Vec3::new(0.5, 64.0, 0.5),
            0.0,
        );
        let default_tag = item_entity_to_nbt(
            &e,
            &test_base([1, 2, 3, 4], Vec3::ZERO),
            None,
            &Default::default(),
        );
        assert!(default_tag.get("Lifespan").is_none());
        let from_default = item_entity_from_nbt(&default_tag, Vec3::ZERO, 0.0).unwrap();
        assert_eq!(from_default.lifespan, ItemEntity::LIFETIME);

        e.lifespan = 12345;
        let extended_tag = item_entity_to_nbt(
            &e,
            &test_base([1, 2, 3, 4], Vec3::ZERO),
            None,
            &Default::default(),
        );
        assert_eq!(extended_tag.get("Lifespan"), Some(&Tag::Int(12345)));
        let from_extended = item_entity_from_nbt(&extended_tag, Vec3::ZERO, 0.0).unwrap();
        assert_eq!(from_extended.lifespan, 12345);

        e.lifespan = ItemEntity::LIFETIME;
        let reset_tag = item_entity_to_nbt(
            &e,
            &test_base([1, 2, 3, 4], Vec3::ZERO),
            Some(&extended_tag),
            &Default::default(),
        );
        assert!(reset_tag.get("Lifespan").is_none());

        let mut float_tag = extended_tag;
        put(
            &mut float_tag,
            "Lifespan",
            Tag::Double(1234.9_f64.to_bits()),
        );
        let from_float = item_entity_from_nbt(&float_tag, Vec3::ZERO, 0.0).unwrap();
        assert_eq!(from_float.lifespan, 1234);
    }
    #[test]
    fn nbt_numeric_flags_decode_and_save_modeled_values_without_raw() {
        let mut kind = crate::mobs::sensor_scan_tests::kind();
        let def = Arc::make_mut(&mut kind);
        def.id = "minecraft:pig".into();
        def.species = crate::mobs::Species::Pig;
        let types = [("minecraft:pig".into(), kind)].into();
        for (input, expected) in [
            (None, false),
            (Some(Tag::Byte(0)), false),
            (Some(Tag::Byte(1)), true),
            (Some(Tag::Byte(-1)), true),
            (Some(Tag::Short(256)), false),
            (Some(Tag::Int(256)), false),
            (Some(Tag::Int(257)), true),
            (Some(Tag::Int(-256)), false),
            (Some(Tag::Long(256)), false),
            (Some(Tag::Long(257)), true),
            (Some(Tag::Long(4294967296)), false),
            (Some(Tag::Long(9007199254740993)), true),
            (Some(Tag::Float(0.5f32.to_bits())), false),
            (Some(Tag::Float((-0.5f32).to_bits())), true),
            (Some(Tag::Float(256.5f32.to_bits())), false),
            (Some(Tag::Float((-255.5f32).to_bits())), false),
            (Some(Tag::Double(0.5f64.to_bits())), false),
            (Some(Tag::Double((-0.5f64).to_bits())), true),
            (Some(Tag::Double(256.5f64.to_bits())), false),
            (Some(Tag::Double((-255.5f64).to_bits())), false),
            (Some(Tag::Float((-1e20f32).to_bits())), false),
            (Some(Tag::Double((-1e20f64).to_bits())), false),
            (Some(Tag::Double(1e20f64.to_bits())), true),
            (Some(string("1")), false),
            (Some(string("true")), false),
            (Some(Tag::compound([("a", Tag::Int(1))])), false),
        ] {
            let mut raw = Tag::compound([
                ("id", string("minecraft:pig")),
                ("Pos", doubles(&[4.5, 200.0, 4.5])),
                ("Health", Tag::Float(10f32.to_bits())),
                ("NoGravity", Tag::Byte(1)),
                ("Unrelated", string("keep")),
            ]);
            if let Some(value) = input.as_ref() {
                for key in ["NoAI", "CanPickUpLoot"] {
                    put(&mut raw, key, value.clone());
                }
            }
            let (_, loaded, synced) = mob_from_nbt(&raw, &types, 7, None).unwrap();
            assert_eq!(synced.no_ai(), expected, "NoAI {input:?}");
            assert_eq!(loaded.can_pick_up_loot(), expected, "pickup {input:?}");
            assert!(synced.no_gravity());
            for source in [None, Some(&raw)] {
                let saved = mob_to_nbt(
                    &loaded,
                    &test_base([45, 0, 0, 1], Vec3::ZERO),
                    synced.read(),
                    source,
                    None,
                    |_| None,
                    &Default::default(),
                );
                assert_eq!(
                    saved.get("NoAI"),
                    expected.then_some(&Tag::Byte(1)),
                    "NoAI {input:?}"
                );
                assert_eq!(
                    saved.get("CanPickUpLoot"),
                    Some(&Tag::Byte(i8::from(expected))),
                    "pickup {input:?}"
                );
                if source.is_some() {
                    assert_eq!(saved.get("Unrelated"), Some(&string("keep")));
                }
            }
        }
    }

    /// `Goat` reads `HasLeftHorn` and `HasRightHorn` with `getBooleanOr(key,
    /// true)`: a number is true when its byte value is not 0, so an int 256
    /// (byte 0) is a lost horn, as `0b` is.
    #[test]
    fn a_goats_horn_flags_are_read_as_bytes() {
        let kind = kind_as("minecraft:goat", crate::mobs::Species::Goat);
        let types = [("minecraft:goat".into(), kind)].into();
        let lost = |left: Option<Tag>| {
            let mut fields = vec![
                ("id", string("minecraft:goat")),
                ("Pos", doubles(&[4.5, 220.0, 4.5])),
            ];
            fields.extend(left.map(|v| ("HasLeftHorn", v)));
            let synced = mob_from_nbt(&Tag::compound(fields), &types, 1, None)
                .unwrap()
                .2;
            let horns = synced.species().and_then(|s| s.horns()).unwrap();
            horns.map(|has| !has)
        };
        assert_eq!(lost(None), [false, false]);
        assert_eq!(lost(Some(Tag::Byte(1))), [false, false]);
        assert_eq!(lost(Some(Tag::Byte(0))), [true, false]);
        assert_eq!(lost(Some(Tag::Int(256))), [true, false]);
        assert_eq!(lost(Some(Tag::Int(257))), [false, false]);
    }

    #[test]
    fn non_mob_saves_drop_mob_flags_without_losing_entity_fields() {
        let uuid = [104, 0, 0, 1];
        let mut kind = crate::mobs::sensor_scan_tests::kind();
        let def = Arc::make_mut(&mut kind);
        def.id = "minecraft:pig".into();
        def.species = crate::mobs::Species::Pig;
        let types = [("minecraft:pig".into(), kind)].into();
        for input in [None, Some(0), Some(1)] {
            for id in [
                "minecraft:oak_boat",
                "minecraft:oak_chest_boat",
                "minecraft:armor_stand",
                "minecraft:item",
                "minecraft:pig",
            ] {
                let mut raw = Tag::compound([
                    ("id", string(id)),
                    ("Pos", doubles(&[4.5, 200.0, 4.5])),
                    ("Motion", doubles(&[0.0, 0.0, 0.0])),
                    ("Silent", Tag::Byte(1)),
                    ("NoGravity", Tag::Byte(1)),
                    ("Invulnerable", Tag::Byte(1)),
                    ("PortalCooldown", Tag::Int(17)),
                    ("Tags", Tag::List(vec![string("audit")])),
                    ("Unrelated", string("keep")),
                    (
                        "Item",
                        item_to_nbt(
                            &crate::items::ItemStack::new("minecraft:stone", 1),
                            &Default::default(),
                        ),
                    ),
                ]);
                if let Some(value) = input {
                    put(&mut raw, "NoAI", Tag::Byte(value));
                    put(&mut raw, "PersistenceRequired", Tag::Byte(value));
                }
                let stand = armor_stand_from_nbt(&raw).unwrap().0;
                let item = item_entity_from_nbt(&raw, Vec3::ZERO, 0.0).unwrap();
                let boat = boat_from_nbt(&raw).unwrap();
                for source in [None, Some(&raw)] {
                    let saved = match id {
                        "minecraft:armor_stand" => armor_stand_to_nbt(
                            &stand,
                            &test_base(uuid, Vec3::new(4.5, 200.0, 4.5)),
                            source,
                            &Default::default(),
                        ),
                        "minecraft:item" => item_entity_to_nbt(
                            &item,
                            &test_base(uuid, Vec3::new(4.5, 200.0, 4.5)),
                            source,
                            &Default::default(),
                        ),
                        "minecraft:pig" => {
                            let (loaded, mut mob, mut synced) =
                                mob_from_nbt(&raw, &types, 1, None).unwrap();
                            let mut live = test_base(uuid, Vec3::new(4.5, 200.0, 4.5));
                            live.flags = loaded.flags;
                            // The writer must use live state, even opposite stale raw values.
                            synced.set_no_ai(input != Some(1));
                            mob.persistent = input != Some(1);
                            mob_to_nbt(
                                &mob,
                                &live,
                                synced.read(),
                                source,
                                None,
                                |_| None,
                                &Default::default(),
                            )
                        }
                        _ => boat_to_nbt(
                            id,
                            boat.0,
                            boat.1,
                            [boat.2, 0.0],
                            (false, 0.0),
                            uuid,
                            source,
                            (id == "minecraft:oak_chest_boat").then_some(&[]),
                            &Default::default(),
                        ),
                    };
                    if id == "minecraft:pig" {
                        let live = input != Some(1);
                        assert_eq!(saved.get("NoAI"), live.then_some(&Tag::Byte(1)));
                        assert_eq!(
                            saved.get("PersistenceRequired"),
                            Some(&Tag::Byte(i8::from(live)))
                        );
                    } else {
                        assert!(saved.get("NoAI").is_none(), "{id} {input:?}");
                        assert!(saved.get("PersistenceRequired").is_none(), "{id} {input:?}");
                    }
                    assert_eq!(saved.get("UUID"), Some(&Tag::IntArray(uuid.to_vec())));
                    assert_eq!(saved.get("Pos"), raw.get("Pos"));
                    if source.is_some() {
                        for key in [
                            "Silent",
                            "NoGravity",
                            "Invulnerable",
                            "PortalCooldown",
                            "Tags",
                            "Unrelated",
                        ] {
                            assert_eq!(saved.get(key), raw.get(key), "{id} {key}");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn animal_integer_loads_save_modeled_values_without_raw_source() {
        let mut kind = crate::mobs::sensor_scan_tests::kind();
        let def = Arc::make_mut(&mut kind);
        def.id = "minecraft:pig".into();
        def.species = crate::mobs::Species::Pig;
        let types = [("minecraft:pig".into(), kind)].into();
        for (input, expected) in [
            (None, 0),
            (Some(Tag::Int(0)), 0),
            (Some(Tag::Byte(-7)), -7),
            (Some(Tag::Short(13)), 13),
            (Some(Tag::Int(i32::MIN)), i32::MIN),
            (Some(Tag::Int(i32::MAX)), i32::MAX),
            (Some(Tag::Long(2147483648)), i32::MIN),
            (Some(Tag::Long(-2147483649)), i32::MAX),
            (Some(Tag::Long(4294967296)), 0),
            (Some(Tag::Long(i64::MAX)), -1),
            (Some(Tag::Long(i64::MIN)), 0),
            (Some(Tag::Float(2.5f32.to_bits())), 2),
            (Some(Tag::Float((-2.5f32).to_bits())), -3),
            (Some(Tag::Double(2.5f64.to_bits())), 2),
            (Some(Tag::Double((-2.5f64).to_bits())), -3),
            (Some(Tag::Float(2147483520f32.to_bits())), 2147483520),
            (Some(Tag::Float(2147483648f32.to_bits())), i32::MAX),
            (Some(Tag::Float((-2147483648f32).to_bits())), i32::MIN),
            (Some(Tag::Float((-2147483904f32).to_bits())), i32::MIN),
            (Some(Tag::Double(2147483647.75f64.to_bits())), i32::MAX),
            (Some(Tag::Double(2147483648f64.to_bits())), i32::MAX),
            (Some(Tag::Double((-2147483647.5f64).to_bits())), i32::MIN),
            (Some(Tag::Double((-2147483648.5f64).to_bits())), i32::MIN),
            (Some(Tag::Double(1e20f64.to_bits())), i32::MAX),
            (Some(Tag::Double((-1e20f64).to_bits())), i32::MIN),
            (Some(Tag::Float(1e20f32.to_bits())), i32::MAX),
            (Some(Tag::Float((-1e20f32).to_bits())), i32::MIN),
        ] {
            let mut raw = Tag::compound([
                ("id", string("minecraft:pig")),
                ("Pos", doubles(&[4.5, 200.0, 4.5])),
                ("NoAI", Tag::Byte(1)),
                ("NoGravity", Tag::Byte(1)),
                ("AgeLocked", Tag::Byte(1)),
                ("Unrelated", string("keep")),
            ]);
            if let Some(value) = input.as_ref() {
                for key in ["Age", "ForcedAge", "InLove"] {
                    put(&mut raw, key, value.clone());
                }
            }
            let (_, mob, synced) = mob_from_nbt(&raw, &types, 1, None).unwrap();
            assert_eq!(
                (mob.extra.age, mob.extra.forced_age, mob.extra.in_love),
                (expected, expected, expected),
                "{input:?}"
            );
            assert!(synced.no_ai() && synced.no_gravity() && synced.age_locked());
            for source in [None, Some(&raw)] {
                let saved = mob_to_nbt(
                    &mob,
                    &test_base([0, 0, 0, 55], Vec3::ZERO),
                    synced.read(),
                    source,
                    None,
                    |_| None,
                    &Default::default(),
                );
                for key in ["Age", "ForcedAge", "InLove"] {
                    assert_eq!(
                        saved.get(key),
                        Some(&Tag::Int(expected)),
                        "{key}: {input:?}"
                    );
                }
                assert_eq!(saved.get("NoAI"), Some(&Tag::Byte(1)));
                assert_eq!(saved.get("AgeLocked"), Some(&Tag::Byte(1)));
                assert_eq!(
                    saved.get("Unrelated"),
                    source.and_then(|tag| tag.get("Unrelated"))
                );
            }
        }
    }

    #[test]
    fn animal_nbt_preserves_signed_integer_in_love_and_defaults_after_removal() {
        let mut kind = crate::mobs::sensor_scan_tests::kind();
        let def = Arc::make_mut(&mut kind);
        def.id = "minecraft:pig".into();
        def.species = crate::mobs::Species::Pig;
        let types = [("minecraft:pig".into(), kind)].into();
        for (input, expected) in [
            (Tag::Int(-32769), -32769),
            (Tag::Int(-32768), -32768),
            (Tag::Int(-129), -129),
            (Tag::Int(-128), -128),
            (Tag::Int(-1), -1),
            (Tag::Byte(-1), -1),
            (Tag::Byte(-128), -128),
            (Tag::Int(0), 0),
            (Tag::Int(1), 1),
            (Tag::Int(37), 37),
        ] {
            let raw = Tag::compound([
                ("id", string("minecraft:pig")),
                ("Pos", doubles(&[4.0, 200.0, 4.0])),
                ("NoAI", Tag::Byte(1)),
                ("NoGravity", Tag::Byte(1)),
                ("InLove", input),
            ]);
            let (_, mob, synced) = mob_from_nbt(&raw, &types, 1, None).unwrap();
            assert_eq!(mob.extra.in_love, expected);
            // Query snapshots and saves both write the live field as an int,
            // regardless of whether there is an old compound to preserve.
            for old in [None, Some(&raw)] {
                let mut saved = mob_to_nbt(
                    &mob,
                    &test_base([0, 0, 0, 1], Vec3::ZERO),
                    synced.read(),
                    old,
                    None,
                    |_| None,
                    &Default::default(),
                );
                assert_eq!(saved.get("InLove"), Some(&Tag::Int(expected)));
                if let Tag::Compound(map) = &mut saved {
                    map.remove_str("InLove");
                }
                let (_, cleared, cleared_synced) = mob_from_nbt(&saved, &types, 2, None).unwrap();
                assert_eq!(cleared.extra.in_love, 0);
                let saved = mob_to_nbt(
                    &cleared,
                    &test_base([0, 0, 0, 1], Vec3::ZERO),
                    cleared_synced.read(),
                    Some(&saved),
                    None,
                    |_| None,
                    &Default::default(),
                );
                assert_eq!(saved.get("InLove"), Some(&Tag::Int(0)));
            }
        }
    }

    #[test]
    fn unknown_fields_survive() {
        let raw = Tag::compound([
            ("id", string("minecraft:item")),
            ("CustomName", string("x")),
            ("Pos", doubles(&[0.5, 64.0, 0.5])),
            (
                "Item",
                Tag::compound([("id", string("minecraft:stone")), ("count", Tag::Int(3))]),
            ),
        ]);
        let e = item_entity_from_nbt(&raw, Vec3::ZERO, 0.0).unwrap();
        let tag = item_entity_to_nbt(
            &e,
            &test_base([0; 4], Vec3::ZERO),
            Some(&raw),
            &Default::default(),
        );
        assert_eq!(text(tag.get("CustomName")).as_deref(), Some("x"));
        assert_eq!(number(tag.get("Health")), Some(5));
    }
    #[test]
    fn armor_stand_loads_and_saves_pitch() {
        let tag = Tag::compound([
            ("id", string("minecraft:armor_stand")),
            (
                "Pos",
                Tag::List(vec![
                    Tag::Double(4103.5f64.to_bits()),
                    Tag::Double(300.0f64.to_bits()),
                    Tag::Double(4103.5f64.to_bits()),
                ]),
            ),
            (
                "Rotation",
                Tag::List(vec![
                    Tag::Float((-170.5f32).to_bits()),
                    Tag::Float((-90.0f32).to_bits()),
                ]),
            ),
        ]);
        let (stand, _, _, rotation_loaded, _) = armor_stand_from_nbt(&tag).unwrap();
        assert_eq!(rotation_loaded, [-170.5, -90.0]);

        let mut base = test_base([1, 2, 3, 4], Vec3::ZERO);
        (base.yaw, base.pitch) = (rotation_loaded[0], rotation_loaded[1]);
        let saved = armor_stand_to_nbt(&stand, &base, None, &Default::default());
        let rot = rotation(&saved);
        assert_eq!(rot[0], -170.5);
        assert_eq!(rot[1], -90.0);

        // Out-of-range pitch (e.g. 450.0f) normalizes to 90.0f matching Entity.setXRot.
        let out_of_range = Tag::compound([
            ("id", string("minecraft:armor_stand")),
            (
                "Pos",
                Tag::List(vec![
                    Tag::Double(0.0f64.to_bits()),
                    Tag::Double(0.0f64.to_bits()),
                    Tag::Double(0.0f64.to_bits()),
                ]),
            ),
            (
                "Rotation",
                Tag::List(vec![
                    Tag::Float(0.0f32.to_bits()),
                    Tag::Float(450.0f32.to_bits()),
                ]),
            ),
        ]);
        let (_, _, _, normalized, _) = armor_stand_from_nbt(&out_of_range).unwrap();
        assert_eq!(normalized[1], 90.0);

        // Nonfinite pitch resets to 0.0f.
        let nonfinite = Tag::compound([
            ("id", string("minecraft:armor_stand")),
            (
                "Pos",
                Tag::List(vec![
                    Tag::Double(0.0f64.to_bits()),
                    Tag::Double(0.0f64.to_bits()),
                    Tag::Double(0.0f64.to_bits()),
                ]),
            ),
            (
                "Rotation",
                Tag::List(vec![
                    Tag::Float(0.0f32.to_bits()),
                    Tag::Float(f32::NAN.to_bits()),
                ]),
            ),
        ]);
        let (_, _, _, nan_rotation, _) = armor_stand_from_nbt(&nonfinite).unwrap();
        assert_eq!(nan_rotation[1], 0.0);
    }

    #[test]
    fn negative_facing_wraps_like_vanilla_direction_codecs() {
        // from3DDataValue: abs(-1 % 6) = 1 (UP); 7 -> 1; -6 -> 0.
        for (raw, want) in [(-1i8, 1u8), (7, 1), (-6, 0), (5, 5), (0, 0)] {
            let tag = Tag::compound([
                ("Facing", Tag::Byte(raw)),
                ("block_pos", Tag::IntArray(vec![0, 0, 0])),
            ]);
            assert_eq!(item_frame_from_nbt(&tag).unwrap().facing, want);
        }
        // from2DDataValue: abs(-1 % 4) = 1.
        let tag = Tag::compound([
            ("facing", Tag::Byte(-1)),
            ("block_pos", Tag::IntArray(vec![0, 0, 0])),
        ]);
        assert_eq!(painting_from_nbt(&tag).unwrap().1, 1);
    }

    #[test]
    fn saved_rotation_is_the_entitys_own() {
        // `/tp <entity> x y z 90 10` sets the entity's yaw and pitch; the save
        // (`/data get ... Rotation`) writes them, not [0, 0].
        let tnt = tnt_to_nbt(
            Vec3::ZERO,
            Vec3::ZERO,
            false,
            0.0,
            20,
            4.0,
            string("minecraft:tnt"),
            [90.0, 10.0],
            [1; 4],
            None,
            None,
        );
        assert_eq!(rotation(&tnt), [90.0, 10.0]);
        let stand = ArmorStand::new(Vec3::ZERO, 0.0);
        let mut base = test_base([1; 4], Vec3::ZERO);
        (base.yaw, base.pitch) = (90.0, 10.0);
        assert_eq!(
            rotation(&armor_stand_to_nbt(
                &stand,
                &base,
                None,
                &Default::default()
            )),
            [90.0, 10.0]
        );
        let cart = vehicle_to_nbt(
            "minecraft:minecart",
            Vec3::ZERO,
            Vec3::ZERO,
            [90.0, 10.0],
            (false, 0.0),
            [1; 4],
            None,
        );
        assert_eq!(rotation(&cart), [90.0, 10.0]);
    }

    #[test]
    fn entities_without_fire_save_zero_and_a_mob_saves_its_speed_instance() {
        // Entity.remainingFireTicks starts at 0; LivingEntity.removeFrost makes
        // the movement_speed instance AttributeMap.pack then saves.
        let orb = orb_from_nbt(&Tag::compound([("Pos", doubles(&[0.0; 3]))]), Vec3::ZERO);
        let tag = orb_to_nbt(&orb, &test_base([0; 4], Vec3::ZERO));
        assert_eq!(tag.get("Fire"), Some(&Tag::Short(0)));
        // A stand summoned this tick has no instance yet; its first tick makes
        // it, and a save that lists it (`/data merge`, a reload) keeps it.
        let attributes = |stand: &ArmorStand| match armor_stand_to_nbt(
            stand,
            &test_base([0; 4], Vec3::ZERO),
            None,
            &Default::default(),
        )
        .get("attributes")
        {
            Some(Tag::List(attrs)) => attrs
                .iter()
                .map(|a| (text(a.get("id")).unwrap(), a.get("base").cloned()))
                .collect::<Vec<_>>(),
            other => panic!("attributes: {other:?}"),
        };
        let mut stand = ArmorStand::new(Vec3::ZERO, 0.0);
        assert_eq!(attributes(&stand), []);
        stand.speed_instance = true;
        let speed = vec![(
            "minecraft:movement_speed".to_owned(),
            Some(Tag::Double(0.7f64.to_bits())),
        )];
        assert_eq!(attributes(&stand), speed);
        let saved = armor_stand_to_nbt(
            &stand,
            &test_base([0; 4], Vec3::ZERO),
            None,
            &Default::default(),
        );
        assert_eq!(attributes(&armor_stand_from_nbt(&saved).unwrap().0), speed);
    }
    #[test]
    fn a_loaded_stand_gains_the_speed_instance_its_first_tick_makes() {
        // Vanilla 26.3: `/summon armor_stand ~ ~ ~ {attributes:[]}` saves `[]` until the
        // first tick, whose removeFrost makes movement_speed (base 0.7d); a saved
        // instance of another attribute stays in front of it.
        let ids = |stand: &ArmorStand, raw: &Tag| match armor_stand_to_nbt(
            stand,
            &test_base([0; 4], Vec3::ZERO),
            Some(raw),
            &Default::default(),
        )
        .get("attributes")
        {
            Some(Tag::List(attrs)) => attrs
                .iter()
                .map(|a| (text(a.get("id")).unwrap(), a.get("base").cloned()))
                .collect::<Vec<_>>(),
            other => panic!("attributes: {other:?}"),
        };
        let health = (
            "minecraft:max_health".to_owned(),
            Some(Tag::Double(20f64.to_bits())),
        );
        let speed = (
            "minecraft:movement_speed".to_owned(),
            Some(Tag::Double(0.7f64.to_bits())),
        );
        let empty = Tag::compound([("attributes", Tag::List(Vec::new()))]);
        let saved = Tag::compound([(
            "attributes",
            Tag::List(vec![Tag::compound([
                ("id", string("minecraft:max_health")),
                ("base", Tag::Double(20f64.to_bits())),
            ])]),
        )]);
        let mut stand = ArmorStand::new(Vec3::ZERO, 0.0);
        assert_eq!(ids(&stand, &empty), []);
        assert_eq!(ids(&stand, &saved), std::slice::from_ref(&health));
        stand.speed_instance = true;
        assert_eq!(ids(&stand, &empty), std::slice::from_ref(&speed));
        assert_eq!(ids(&stand, &saved), [health, speed]);
    }
    #[test]
    fn summoned_trident_defaults_are_not_pickable_or_already_shot() {
        let raw = Tag::compound([
            ("Pos", doubles(&[0.0, 0.0, 0.0])),
            ("LeftOwner", Tag::Byte(0)),
        ]);
        let loaded = trident_from_nbt(&raw).unwrap();
        assert_eq!(loaded.pickup, Pickup::Disallowed);
        assert!(!loaded.left_owner && !loaded.has_been_shot);
        let trident = ItemStack::new("minecraft:trident", 1);
        let tag = trident_to_nbt(
            &TridentSave {
                position: Vec3::ZERO,
                motion: Vec3::ZERO,
                yaw: 0.0,
                pitch: 0.0,
                in_ground: false,
                life: 0,
                shake: 0,
                dealt_damage: false,
                critical: loaded.critical,
                pickup: loaded.pickup,
                left_owner: loaded.left_owner,
                has_been_shot: loaded.has_been_shot,
                owner: loaded.owner,
                no_gravity: false,
                on_ground: false,
                fire_ticks: 0,
                fall_distance: 0.0,
                sound_event: TRIDENT_HIT_GROUND,
                item: &trident,
            },
            [0; 4],
            Some(&raw),
            &Default::default(),
        );
        assert!(tag.get("LeftOwner").is_none());
        assert_eq!(tag.get("HasBeenShot"), Some(&Tag::Byte(0)));
        assert_eq!(tag.get("pickup"), Some(&Tag::Byte(0)));
    }
    /// `AbstractArrow` NBT save/load round-trips `crit` for both false and true.
    #[test]
    fn a_trident_round_trips_its_crit_flag() {
        let item = ItemStack::new("minecraft:trident", 1);
        for crit in [false, true] {
            let tag = trident_to_nbt(
                &TridentSave {
                    position: Vec3::new(7.5, 0.0, 7.5),
                    motion: Vec3::ZERO,
                    yaw: 0.0,
                    pitch: 0.0,
                    in_ground: false,
                    life: 0,
                    shake: 0,
                    dealt_damage: false,
                    critical: crit,
                    pickup: Pickup::Disallowed,
                    left_owner: false,
                    has_been_shot: false,
                    owner: None,
                    no_gravity: false,
                    on_ground: false,
                    fire_ticks: 0,
                    fall_distance: 0.0,
                    sound_event: TRIDENT_HIT_GROUND,
                    item: &item,
                },
                [0; 4],
                None,
                &Default::default(),
            );
            assert_eq!(tag.get("crit"), Some(&Tag::Byte(i8::from(crit))));
            assert_eq!(trident_from_nbt(&tag).unwrap().critical, crit);
        }
        // An absent `crit` is false, a nonzero one true (getBooleanOr).
        let absent = Tag::compound([("Pos", doubles(&[0.0, 0.0, 0.0]))]);
        assert!(!trident_from_nbt(&absent).unwrap().critical);
        let sentinel = Tag::compound([("Pos", doubles(&[0.0, 0.0, 0.0])), ("crit", Tag::Byte(2))]);
        assert!(trident_from_nbt(&sentinel).unwrap().critical);
    }
    #[test]
    fn orbs_keep_their_count() {
        let at = ("Pos", doubles(&[1.0, 2.0, 3.0]));
        let loaded = [at, ("Value", Tag::Short(7)), ("Age", Tag::Short(3))];
        let o = orb_from_nbt(
            &Tag::compound(
                loaded
                    .into_iter()
                    .chain([("Count", Tag::Int(3)), ("Air", Tag::Short(32767))]),
            ),
            Vec3::ZERO,
        );
        let tag = orb_to_nbt(&o, &test_base([0; 4], Vec3::ZERO));
        let back = orb_from_nbt(&tag, Vec3::ZERO);
        assert_eq!(back.value, 7);
        assert_eq!(back.count, 3);
        // Entity.load keeps the saved Air; the orb writes it back unchanged.
        assert_eq!(back.air, 32767);
        assert_eq!(tag.get("Air"), Some(&Tag::Short(32767)));
        assert_eq!(
            orb_to_nbt(&back, &test_base([0; 4], Vec3::ZERO)).get("Air"),
            Some(&Tag::Short(32767))
        );
    }
    /// `ExperienceOrb.readAdditionalSaveData` reads `Age` with `getShortOr`,
    /// unclamped, and `addAdditionalSaveData` writes `(short) age`: `Age:-100s`
    /// loads as -100, saves `-99s` after one `++age`, and an age past a short
    /// wraps.
    #[test]
    fn an_orb_keeps_a_negative_age() {
        let at = ("Pos", doubles(&[1.0, 2.0, 3.0]));
        let mut o = orb_from_nbt(&Tag::compound([at, ("Age", Tag::Short(-100))]), Vec3::ZERO);
        assert_eq!(o.age, -100);
        o.age += 1;
        assert_eq!(
            orb_to_nbt(&o, &test_base([0; 4], Vec3::ZERO)).get("Age"),
            Some(&Tag::Short(-99))
        );
        o.age = 40_000;
        assert_eq!(
            orb_to_nbt(&o, &test_base([0; 4], Vec3::ZERO)).get("Age"),
            Some(&Tag::Short(-25_536))
        );
    }
    #[test]
    fn every_orb_set_experience_orb_accepts_reloads_unchanged() {
        let at = Tag::compound([("Pos", doubles(&[1.0, 2.0, 3.0]))]);
        let mut o = orb_from_nbt(&at, Vec3::ZERO);
        for (value, count) in [(11, 1), (32767, 2147483647), (-32768, 1)] {
            (o.value, o.count) = (value, count);
            let back = orb_from_nbt(&orb_to_nbt(&o, &test_base([0; 4], Vec3::ZERO)), Vec3::ZERO);
            assert_eq!((back.value, back.count), (value, count));
        }
    }
    /// `ExperienceOrb.addAdditionalSaveData` writes `(short) getValue()` and `int count`;
    /// `readAdditionalSaveData` reads `Value` with `getShortOr(..., 0)` and `Count` with
    /// `ExtraCodecs.POSITIVE_INT.orElse(1)`.
    #[test]
    fn orb_nbt_validates_persisted_value_and_count_representations() {
        let at = ("Pos", doubles(&[1.0, 2.0, 3.0]));
        let mut o = orb_from_nbt(&Tag::compound([at.clone()]), Vec3::ZERO);
        for (value, saved) in [(0, 0), (-5, -5), (40_000, -25_536)] {
            o.value = value;
            o.count = 2;
            let tag = orb_to_nbt(&o, &test_base([0; 4], Vec3::ZERO));
            assert_eq!(tag.get("Value"), Some(&Tag::Short(saved)));
            assert_eq!(orb_from_nbt(&tag, Vec3::ZERO).value, i32::from(saved));
        }
        o.value = 7;
        o.count = i32::MAX as u32;
        let tag = orb_to_nbt(&o, &test_base([0; 4], Vec3::ZERO));
        assert_eq!(tag.get("Count"), Some(&Tag::Int(i32::MAX)));
        assert_eq!(orb_from_nbt(&tag, Vec3::ZERO).count, i32::MAX as u32);
        for bad_count in [
            Tag::Int(0),
            Tag::Int(-5),
            Tag::Long(i64::from(i32::MAX) + 1),
        ] {
            let loaded = orb_from_nbt(
                &Tag::compound([at.clone(), ("Count", bad_count)]),
                Vec3::ZERO,
            );
            assert_eq!(loaded.count, 1);
        }
    }
    /// `Entity.saveWithoutId` writes `Fire` for every entity and `Entity.load`
    /// reads it back with `getShortOr("Fire", 0)`: a summon's `Fire:40s` and the
    /// `-1s` an entity carries after leaving water both survive, an absent key
    /// is 0, and the short wraps like `(short) remainingFireTicks`.
    #[test]
    fn orbs_save_and_load_their_fire() {
        let o = orb_from_nbt(
            &Tag::compound([
                ("Pos", doubles(&[1.0, 2.0, 3.0])),
                ("Value", Tag::Short(7)),
                ("Age", Tag::Short(3)),
            ]),
            Vec3::ZERO,
        );
        let mut base = test_base([0; 4], Vec3::ZERO);
        for (ticks, saved) in [(0, 0), (40, 40), (-1, -1), (300, 300), (40_000, -25_536)] {
            base.fire_ticks = ticks;
            let tag = orb_to_nbt(&o, &base);
            assert_eq!(tag.get("Fire"), Some(&Tag::Short(saved)), "saved {ticks}");
            assert_eq!(fire_ticks_from_nbt(&tag), i32::from(saved));
        }
        let mut tag = orb_to_nbt(&o, &base);
        let Tag::Compound(map) = &mut tag else {
            unreachable!()
        };
        map.remove_str("Fire");
        assert_eq!(fire_ticks_from_nbt(&tag), 0);
    }
}

/// `Brain.Packed`: serialize each owned Warden Unit memory from its live slot.
fn write_warden_owned_memories(m: &Mob, map: &mut EntityTagWriter) {
    let brain = map
        .entry("Brain".into())
        .or_insert_with(|| Tag::Compound(Compound::new()));
    if !matches!(brain, Tag::Compound(_)) {
        *brain = Tag::Compound(Compound::new());
    }
    let Tag::Compound(brain) = brain else {
        unreachable!()
    };
    let memories = brain
        .entry("memories".into())
        .or_insert_with(|| Tag::Compound(Compound::new()));
    if !matches!(memories, Tag::Compound(_)) {
        *memories = Tag::Compound(Compound::new());
    }
    let Tag::Compound(memories) = memories else {
        unreachable!()
    };
    let mem = m.extra.warden.as_ref().map(|st| &st.brain.mem);
    for (key, slot) in [
        ("minecraft:is_emerging", mem.map(|mem| &mem.is_emerging)),
        ("minecraft:dig_cooldown", mem.map(|mem| &mem.dig_cooldown)),
        (
            "minecraft:sonic_boom_cooldown",
            mem.map(|mem| &mem.sonic_boom_cooldown),
        ),
    ] {
        if let Some(slot) = slot.filter(|slot| slot.present()) {
            let mut entry = Tag::compound([("value", Tag::Compound(Compound::new()))]);
            if slot.ttl() != i64::MAX {
                put(&mut entry, "ttl", Tag::Long(slot.ttl()));
            }
            memories.insert(key.into(), entry);
        } else {
            memories.remove(&key.into());
        }
    }
}
/// `Brain` / `ExpirableValue`: Unit values with a lenient optional numeric TTL.
fn restore_warden_owned_memories(m: &mut Mob, tag: &Tag) {
    let memories = tag.get("Brain").and_then(|brain| brain.get("memories"));
    let Some(st) = m.extra.warden.as_mut() else {
        return;
    };
    for (key, slot) in [
        ("minecraft:is_emerging", &mut st.brain.mem.is_emerging),
        ("minecraft:dig_cooldown", &mut st.brain.mem.dig_cooldown),
        (
            "minecraft:sonic_boom_cooldown",
            &mut st.brain.mem.sonic_boom_cooldown,
        ),
    ] {
        let Some(entry) = memories.and_then(|memories| memories.get(key)) else {
            // Fresh Java read/load: absent entries do not retain finalize's slot.
            slot.clear();
            continue;
        };
        if !matches!(entry.get("value"), Some(Tag::Compound(value)) if value.is_empty()) {
            continue; // Unmeasured malformed shapes retain existing initialization.
        }
        match sunrise_game_data::nbt_value::number(entry.get("ttl")) {
            Some(ttl) => slot.set_ttl((), ttl),
            None => slot.set(()),
        }
    }
}

fn write_axolotl_memories(m: &Mob, map: &mut EntityTagWriter) {
    let brain = map
        .entry("Brain".into())
        .or_insert_with(|| Tag::Compound(Compound::new()));
    if !matches!(brain, Tag::Compound(_)) {
        *brain = Tag::Compound(Compound::new());
    }
    let Tag::Compound(brain) = brain else { return };
    let memories = brain
        .entry("memories".into())
        .or_insert_with(|| Tag::Compound(Compound::new()));
    if !matches!(memories, Tag::Compound(_)) {
        *memories = Tag::Compound(Compound::new());
    }
    let Tag::Compound(memories) = memories else {
        return;
    };
    let mm = m.extra.animal_brain.as_deref().map(|b| &b.mem);
    let hunting = mm.and_then(|mem| {
        let slot = &mem.hunting_cooldown;
        slot.value().map(|value| {
            let mut entry = Tag::compound([("value", Tag::Byte(i8::from(value)))]);
            if slot.ttl() != i64::MAX {
                put(&mut entry, "ttl", Tag::Long(slot.ttl()));
            }
            entry
        })
    });
    // ExpirableValue.codec: integer value and optional finite long TTL.
    let integer_memory = |slot: &crate::mobs::animal_brain::Slot<i32>| {
        slot.value().map(|v| {
            let mut entry = Tag::compound([("value", Tag::Int(v))]);
            if slot.ttl() != i64::MAX {
                put(&mut entry, "ttl", Tag::Long(slot.ttl()));
            }
            entry
        })
    };
    let play_dead = mm.and_then(|m| integer_memory(&m.play_dead_ticks));
    let temptation = mm.and_then(|m| integer_memory(&m.temptation_cooldown_ticks));
    for (key, value) in [
        ("minecraft:has_hunting_cooldown", hunting),
        ("minecraft:play_dead_ticks", play_dead),
        ("minecraft:temptation_cooldown_ticks", temptation),
    ] {
        if let Some(value) = value {
            memories.insert(key.into(), value);
        } else {
            memories.remove(&key.into());
        }
    }
}
/// Saved variants and fish/axolotl bucket flags. Missing variants use a
/// medium salmon or index 0; a missing bucket flag is false.
fn read_variant(m: &mut Mob, synced: &mut MobSyncedWork, tag: &Tag) {
    use crate::mobs::Species as S;
    // AbstractFish/Axolotl: false when absent. Tadpole.setFromBucket ignores the input.
    if matches!(
        m.species(),
        S::Cod | S::Salmon | S::Pufferfish | S::TropicalFish | S::Axolotl
    ) && let Some(species) = synced.species_mut()
    {
        species.set_from_bucket(flag(tag, "FromBucket"));
    }
    let int = |key| number(tag.get(key)).unwrap_or(0) as i32;
    match m.species() {
        S::Parrot => m.extra.variant = int("Variant").clamp(0, 4) as u8, // CLAMP
        S::Axolotl => m.extra.variant = ((int("Variant") as u32).min(5) % 5) as u8, // ZERO: lucy
        // Rabbit.Variant.LEGACY_CODEC: an unknown id is brown.
        S::Rabbit => {
            m.extra.variant = match int("RabbitType") {
                v @ (0..=5 | 99) => v as u8,
                _ => 0,
            }
        }
        S::Salmon => {
            m.extra.variant = text(tag.get("type"))
                .and_then(|t| SALMON_SIZES.iter().position(|v| *v == t))
                .unwrap_or(1) as u8;
        }
        S::TropicalFish => {
            let packed = int("Variant");
            let (size, index) = (packed & 0xFF, (packed >> 8) & 0xFF);
            // TropicalFish.Pattern.byId: an unknown id is a kob.
            m.extra.variant = if size <= 1 && index < 6 {
                (size * 6 + index) as u8
            } else {
                0
            };
            // TropicalFish.getBaseColor/getPatternColor use DyeColor.byId:
            // read the full byte, then default invalid color ids to white.
            let color = |shift| match (packed >> shift) & 0xFF {
                value @ 0..=15 => value as u8,
                _ => 0,
            };
            m.extra.variant2 = color(16);
            m.extra.variant3 = color(24);
        }
        _ => {}
    }
}
fn restore_axolotl_memories(m: &mut Mob, base: &EntityBase, tag: &Tag) {
    let memories = tag.get("Brain").and_then(|b| b.get("memories"));
    // Initialize/clear the slot without applying the runtime setter's positive-TTL rule to saved data.
    crate::mobs::animal_brain::set_hunting_cooldown(m, base, 0);
    if let Some(b) = m.extra.animal_brain.as_mut() {
        if let Some(entry) = memories.and_then(|v| v.get("minecraft:has_hunting_cooldown"))
            && let Some(value) = float(entry.get("value"))
        {
            // NbtOps boolean numbers use doubleValue()!=0; ExpirableValue's optional TTL is lenient.
            let ttl = number(entry.get("ttl")).unwrap_or(i64::MAX);
            b.mem.hunting_cooldown.set_ttl(value != 0.0, ttl);
        }
        for (key, slot) in [
            ("minecraft:play_dead_ticks", &mut b.mem.play_dead_ticks),
            (
                "minecraft:temptation_cooldown_ticks",
                &mut b.mem.temptation_cooldown_ticks,
            ),
        ] {
            if let Some(entry) = memories.and_then(|b| b.get(key))
                && let Some(value) = number(entry.get("value"))
            {
                // ExpirableValue.codec's lenient optional TTL defaults to permanent.
                slot.set_ttl(value as i32, number(entry.get("ttl")).unwrap_or(i64::MAX));
            }
        }
    }
}
/// `Axolotl.Variant` names, by id.
pub const AXOLOTL_VARIANTS: [&str; 5] = ["lucy", "wild", "gold", "cyan", "blue"];
/// `Salmon.Variant` names, by id.
const SALMON_SIZES: [&str; 3] = ["small", "medium", "large"];
/// `TropicalFish.Pattern` names in enum order: the six small patterns, then
/// the six large ones (the order of `extra.variant`).
pub const TROPICAL_PATTERNS: [&str; 12] = [
    "kob",
    "sunstreak",
    "snooper",
    "dasher",
    "brinely",
    "spotty",
    "flopper",
    "stripey",
    "glitter",
    "blockfish",
    "betty",
    "clayfish",
];
/// `Bucketable.saveDefaultDataToBucketTag`, with the age an axolotl and a
/// tadpole add (`saveToBucketTag`).
pub fn bucket_data(m: &Mob, base: &EntityBase, synced: MobSyncedRef<'_>) -> Tag {
    let mut data = Tag::compound([("Health", Tag::Float(synced.health().to_bits()))]);
    if matches!(
        m.species(),
        crate::mobs::Species::Axolotl | crate::mobs::Species::Tadpole
    ) {
        put(&mut data, "Age", Tag::Int(m.extra.age));
        put(
            &mut data,
            "AgeLocked",
            Tag::Byte(i8::from(synced.age_locked())),
        );
    }
    for (key, on) in [
        ("NoAI", synced.no_ai()),
        ("Silent", synced.silent()),
        ("NoGravity", synced.no_gravity()),
        ("Glowing", m.has_glowing_tag),
        ("Invulnerable", base.flags.contains(BaseFlags::INVULNERABLE)),
        ("PersistenceRequired", m.persistent),
    ] {
        if on {
            put(&mut data, key, Tag::Byte(1));
        }
    }
    if let Some(ttl) = crate::mobs::animal_brain::hunting_cooldown(m) {
        put(&mut data, "HuntingCooldown", Tag::Long(ttl));
    }
    // SulfurCube.saveToBucketTag: after the default data, its age.
    if m.species() == crate::mobs::Species::SulfurCube {
        put(&mut data, "age", Tag::Int(m.extra.age));
        put(
            &mut data,
            "age_locked",
            Tag::Byte(i8::from(synced.age_locked())),
        );
    }
    data
}
pub fn bucket_components(
    m: &Mob,
    base: &EntityBase,
    synced: MobSyncedRef<'_>,
) -> crate::item_data::StackData {
    let mut data = crate::item_data::StackData::default();
    data.custom_name = synced
        .custom_name()
        .and_then(decode_custom_name_text)
        .map(|name| Tag::String(name.plain().as_str().into()));
    data.set_other(
        "minecraft:bucket_entity_data",
        Some(bucket_data(m, base, synced)),
    );
    // SulfurCube.saveToBucketTag: the body block, when it has one.
    if m.species() == crate::mobs::Species::SulfurCube
        && let Some(body) = m.extra.body_stack()
    {
        data.set_other(
            "minecraft:sulfur_cube_content",
            Some(crate::item_data::raw_template_tag(body)),
        );
    }
    if m.species() == crate::mobs::Species::Axolotl {
        let variant = AXOLOTL_VARIANTS
            .get(usize::from(m.extra.variant))
            .unwrap_or(&"lucy");
        data.set_other("minecraft:axolotl/variant", Some(string(variant)));
    }
    // Salmon.saveToBucketTag: the size.
    if m.species() == crate::mobs::Species::Salmon {
        let size = SALMON_SIZES
            .get(usize::from(m.extra.variant))
            .unwrap_or(&"medium");
        data.set_other("minecraft:salmon/size", Some(string(size)));
    }
    // TropicalFish.saveToBucketTag: the pattern and both colours.
    if m.species() == crate::mobs::Species::TropicalFish {
        let dye = |i: u8| sunrise_level::dyes::DYE_NAMES[usize::from(i) & 15];
        let pattern = TROPICAL_PATTERNS
            .get(usize::from(m.extra.variant))
            .unwrap_or(&"kob");
        data.set_other("minecraft:tropical_fish/pattern", Some(string(pattern)));
        data.set_other(
            "minecraft:tropical_fish/base_color",
            Some(string(dye(m.extra.variant2))),
        );
        data.set_other(
            "minecraft:tropical_fish/pattern_color",
            Some(string(dye(m.extra.variant3))),
        );
    }
    data
}
/// `Entity.applyComponentsFromItemStack` → the spawned mob's
/// `applyImplicitComponents`: a bucket's contents (`MobBucketItem.spawn`) and
/// a spawn egg (`PostSpawnProcessor.apply`) both land here. Vanilla applies
/// these after `finalizeSpawn`, so a component wins over the biome variant.
pub fn apply_item_components(
    m: &mut Mob,
    base: &mut EntityBase,
    synced: &mut MobSyncedWork,
    stack: &crate::items::ItemStack,
) {
    let Some(components) = stack.data() else {
        return;
    };
    if let Some(name) = stack.custom_name() {
        synced.set_custom_name(Some(SlotComponent(sunrise_protocol::text::literal(&name))));
    }
    if m.species() == crate::mobs::Species::SulfurCube
        && let Some(body) = components.template_stack("minecraft:sulfur_cube_content")
    {
        m.extra.set_body_stack(Some(body));
    }
    if let Some(data) = components.other("minecraft:bucket_entity_data") {
        if let Some(v) = number(data.get("Age")) {
            m.extra.age = v as i32;
        }
        if let Some(v) = number(data.get("AgeLocked")) {
            synced.set_age_locked(v != 0);
        }
        // Keep old Sunrise buckets readable; the modern component below takes precedence.
        if let Some(v) = number(data.get("Variant")) {
            m.extra.variant = v as u8;
        }
        if let Some(v) = float(data.get("Health")) {
            synced.set_health(v as f32);
        }
        let on = |key| number(data.get(key)).map(|v| v != 0);
        if let Some(v) = on("NoAI") {
            synced.set_no_ai(v);
        }
        if let Some(v) = on("Silent") {
            synced.set_silent(v);
        }
        if let Some(v) = on("NoGravity") {
            synced.set_no_gravity(v);
        }
        if let Some(v) = on("Glowing") {
            m.has_glowing_tag = v;
        }
        if let Some(v) = on("Invulnerable") {
            base.flags.set(BaseFlags::INVULNERABLE, v);
        }
        m.persistent |= flag(data, "PersistenceRequired");
        if m.species() == crate::mobs::Species::Axolotl {
            crate::mobs::animal_brain::set_hunting_cooldown(
                m,
                base,
                number(data.get("HuntingCooldown")).unwrap_or(0),
            );
        }
    }
    if m.species() == crate::mobs::Species::Axolotl
        && let Some(name) = text(components.other("minecraft:axolotl/variant"))
        && let Some(id) = AXOLOTL_VARIANTS
            .iter()
            .position(|&v| v == name.trim_start_matches("minecraft:"))
    {
        m.extra.variant = id as u8;
    }
    // Salmon.applyImplicitComponents: the size.
    if m.species() == crate::mobs::Species::Salmon
        && let Some(name) = text(components.other("minecraft:salmon/size"))
        && let Some(id) = SALMON_SIZES
            .iter()
            .position(|&v| v == name.trim_start_matches("minecraft:"))
    {
        m.extra.variant = id as u8;
    }
    // TropicalFish.applyImplicitComponent: the pattern and both colours.
    if m.species() == crate::mobs::Species::TropicalFish {
        let name = |key| text(components.other(key));
        let dye = |key| {
            name(key).and_then(|n| {
                sunrise_level::dyes::DYE_NAMES
                    .iter()
                    .position(|&v| v == n.trim_start_matches("minecraft:"))
            })
        };
        if let Some(id) = name("minecraft:tropical_fish/pattern").and_then(|n| {
            TROPICAL_PATTERNS
                .iter()
                .position(|&v| v == n.trim_start_matches("minecraft:"))
        }) {
            m.extra.variant = id as u8;
        }
        if let Some(id) = dye("minecraft:tropical_fish/base_color") {
            m.extra.variant2 = id as u8;
        }
        if let Some(id) = dye("minecraft:tropical_fish/pattern_color") {
            m.extra.variant3 = id as u8;
        }
    }
    // Enum variant components (`applyImplicitComponents`). Registry-backed
    // variants resolve against the world's `VariantTables` in
    // `apply_item_variant_components`.
    let species = m.species();
    let variant = match species {
        // Fox.applyImplicitComponent: `setVariant` from the component
        // alone, so a spawn egg carrying one hatches that variant.
        crate::mobs::Species::Fox => Some("minecraft:fox/variant"),
        // Horse.applyImplicitComponent: `setVariant` sets the coat colour and
        // keeps the markings the spawn picked (`getTypeVariant() & -256`),
        // which Sunrise keeps in `extra.variant2` and leaves alone here.
        crate::mobs::Species::Horse => Some("minecraft:horse/variant"),
        // Llama.applyImplicitComponent, which a trader llama inherits.
        crate::mobs::Species::Llama | crate::mobs::Species::TraderLlama => {
            Some("minecraft:llama/variant")
        }
        _ => None,
    };
    if let Some(name) = variant.and_then(|id| text(components.other(id))) {
        m.extra.variant = crate::mobs::finalize::variant_index(species, &name);
    }
    // MushroomCow.applyImplicitComponents: `Variant.DEFAULT` is red, as the
    // save's `Type` reads it.
    if species == crate::mobs::Species::Mooshroom
        && let Some(name) = text(components.other("minecraft:mooshroom/variant"))
    {
        m.extra.variant = u8::from(name.trim_start_matches("minecraft:") == "brown");
    }
    // Sheep.applyImplicitComponents: the wool colour, a DyeColor id.
    if species == crate::mobs::Species::Sheep
        && let Some(name) = text(components.other("minecraft:sheep/color"))
        && let Some(i) = sunrise_level::dyes::DYE_NAMES
            .iter()
            .position(|c| *c == name.trim_start_matches("minecraft:"))
    {
        m.extra.color = i as u8;
    }
}

/// Apply registry-backed variant and sound-variant item components
/// (`Pig`/`Cow`/`Chicken`/`Wolf`/`Cat`/`Frog`/`ZombieNautilus.applyImplicitComponents`)
/// against the world's `VariantTables`.
pub fn apply_item_variant_components(
    m: &Mob,
    synced: &mut MobSyncedWork,
    stack: &crate::items::ItemStack,
    variants: &crate::mobs::variants::VariantTables,
) {
    let Some(components) = stack.data() else {
        return;
    };
    let Some(s) = synced.species_mut() else {
        return;
    };
    let named = |key: &str| text(components.other(key));
    match m.species() {
        crate::mobs::Species::Wolf => {
            if let Some(r) = named("minecraft:wolf/variant").and_then(|n| variants.wolf.lookup(&n))
            {
                s.set_wolf_variant(r);
            }
            if let Some(r) =
                named("minecraft:wolf/sound_variant").and_then(|n| variants.wolf_sound.lookup(&n))
            {
                s.set_wolf_sound_variant(r);
            }
        }
        crate::mobs::Species::Cat => {
            if let Some(r) = named("minecraft:cat/variant").and_then(|n| variants.cat.lookup(&n)) {
                s.set_cat_variant(r);
            }
            if let Some(r) =
                named("minecraft:cat/sound_variant").and_then(|n| variants.cat_sound.lookup(&n))
            {
                s.set_cat_sound_variant(r);
            }
        }
        crate::mobs::Species::Pig => {
            if let Some(r) = named("minecraft:pig/variant").and_then(|n| variants.pig.lookup(&n)) {
                s.set_pig_variant(r);
            }
            if let Some(r) =
                named("minecraft:pig/sound_variant").and_then(|n| variants.pig_sound.lookup(&n))
            {
                s.set_pig_sound_variant(r);
            }
        }
        crate::mobs::Species::Cow => {
            if let Some(r) = named("minecraft:cow/variant").and_then(|n| variants.cow.lookup(&n)) {
                s.set_cow_variant(r);
            }
            if let Some(r) =
                named("minecraft:cow/sound_variant").and_then(|n| variants.cow_sound.lookup(&n))
            {
                s.set_cow_sound_variant(r);
            }
        }
        crate::mobs::Species::Chicken => {
            if let Some(r) =
                named("minecraft:chicken/variant").and_then(|n| variants.chicken.lookup(&n))
            {
                s.set_chicken_variant(r);
            }
            if let Some(r) = named("minecraft:chicken/sound_variant")
                .and_then(|n| variants.chicken_sound.lookup(&n))
            {
                s.set_chicken_sound_variant(r);
            }
        }
        crate::mobs::Species::Frog => {
            if let Some(r) = named("minecraft:frog/variant").and_then(|n| variants.frog.lookup(&n))
            {
                s.set_frog_variant(r);
            }
        }
        crate::mobs::Species::ZombieNautilus => {
            if let Some(r) = named("minecraft:zombie_nautilus/variant")
                .and_then(|n| variants.zombie_nautilus.lookup(&n))
            {
                s.set_zombie_nautilus_variant(r);
            }
        }
        _ => {}
    }
}

/// Resolve registry-backed mob variants from saved NBT against the world's
/// `VariantTables` (`VariantUtils.readVariant` +
/// `Wolf`/`Cat`/`Pig`/`Cow`/`Chicken`/`Frog`/`ZombieNautilus.readAdditionalSaveData`).
/// Missing or unknown ids leave the vanilla default (`getDefaultOrAny`).
pub fn read_mob_variants(
    m: &Mob,
    synced: &mut MobSyncedWork,
    tag: &Tag,
    variants: &crate::mobs::variants::VariantTables,
) {
    let Some(s) = synced.species_mut() else {
        return;
    };
    let saved = |key: &str| text(tag.get(key));
    match m.species() {
        crate::mobs::Species::Wolf => {
            if let Some(r) = saved("variant")
                .and_then(|v| variants.wolf.lookup(&v))
                .or_else(|| variants.wolf.default_or_any("minecraft:pale"))
            {
                s.set_wolf_variant(r);
            }
            if let Some(r) = saved("sound_variant")
                .and_then(|v| variants.wolf_sound.lookup(&v))
                .or_else(|| variants.wolf_sound.default_or_any("minecraft:classic"))
            {
                s.set_wolf_sound_variant(r);
            }
        }
        crate::mobs::Species::Cat => {
            if let Some(r) = saved("variant")
                .and_then(|v| variants.cat.lookup(&v))
                .or_else(|| variants.cat.default_or_any("minecraft:black"))
            {
                s.set_cat_variant(r);
            }
            if let Some(r) = saved("sound_variant")
                .and_then(|v| variants.cat_sound.lookup(&v))
                .or_else(|| variants.cat_sound.default_or_any("minecraft:classic"))
            {
                s.set_cat_sound_variant(r);
            }
        }
        crate::mobs::Species::Pig => {
            if let Some(r) = saved("variant")
                .and_then(|v| variants.pig.lookup(&v))
                .or_else(|| variants.pig.default_or_any("minecraft:temperate"))
            {
                s.set_pig_variant(r);
            }
            if let Some(r) = saved("sound_variant")
                .and_then(|v| variants.pig_sound.lookup(&v))
                .or_else(|| variants.pig_sound.default_or_any("minecraft:classic"))
            {
                s.set_pig_sound_variant(r);
            }
        }
        crate::mobs::Species::Cow => {
            if let Some(r) = saved("variant")
                .and_then(|v| variants.cow.lookup(&v))
                .or_else(|| variants.cow.default_or_any("minecraft:temperate"))
            {
                s.set_cow_variant(r);
            }
            if let Some(r) = saved("sound_variant")
                .and_then(|v| variants.cow_sound.lookup(&v))
                .or_else(|| variants.cow_sound.default_or_any("minecraft:classic"))
            {
                s.set_cow_sound_variant(r);
            }
        }
        crate::mobs::Species::Chicken => {
            if let Some(r) = saved("variant")
                .and_then(|v| variants.chicken.lookup(&v))
                .or_else(|| variants.chicken.default_or_any("minecraft:temperate"))
            {
                s.set_chicken_variant(r);
            }
            if let Some(r) = saved("sound_variant")
                .and_then(|v| variants.chicken_sound.lookup(&v))
                .or_else(|| variants.chicken_sound.default_or_any("minecraft:classic"))
            {
                s.set_chicken_sound_variant(r);
            }
        }
        crate::mobs::Species::Frog => {
            if let Some(r) = saved("variant")
                .and_then(|v| variants.frog.lookup(&v))
                .or_else(|| variants.frog.default_or_any("minecraft:temperate"))
            {
                s.set_frog_variant(r);
            }
        }
        crate::mobs::Species::ZombieNautilus => {
            if let Some(r) = saved("variant")
                .and_then(|v| variants.zombie_nautilus.lookup(&v))
                .or_else(|| {
                    variants
                        .zombie_nautilus
                        .default_or_any("minecraft:temperate")
                })
            {
                s.set_zombie_nautilus_variant(r);
            }
        }
        _ => {}
    }
}

/// `mob_from_nbt` followed by [`read_mob_variants`].
pub fn mob_from_nbt_with_variants(
    tag: &Tag,
    types: &HashMap<String, Arc<MobType>>,
    id: u32,
    registry: Option<&BlockRegistry>,
    variants: &crate::mobs::variants::VariantTables,
) -> Option<(EntityBase, Mob, MobSyncedWork)> {
    let (base, mob, mut synced) = mob_from_nbt(tag, types, id, registry)?;
    read_mob_variants(&mob, &mut synced, tag, variants);
    Some((base, mob, synced))
}

#[cfg(test)]
mod axolotl_nbt_tests;

#[cfg(test)]
mod sheep_nbt_tests;

#[cfg(test)]
mod item_component_tests;

#[cfg(test)]
mod fireball_nbt_tests;

#[cfg(test)]
mod neutral_anger_tests;

#[cfg(test)]
mod uuid_bridge_tests;

#[cfg(test)]
mod warden_anger_tests;

#[cfg(test)]
mod held_item_name_tests;

#[cfg(test)]
mod shulker_bullet_nbt_tests;

#[cfg(test)]
#[path = "spectral_duration_nbt_tests.rs"]
mod spectral_duration_nbt_tests;

#[cfg(test)]
mod mod_thrown_nbt_tests;

#[cfg(test)]
mod equipment_tests;

#[cfg(test)]
mod axolotl_memory_ttl_tests;

#[cfg(test)]
mod generic_home_nbt_tests;

#[cfg(test)]
mod piglin_live_anger_memory_tests;

#[cfg(test)]
mod pickup_loot_save_tests;

#[cfg(test)]
mod stand_fall_save_tests;

#[cfg(test)]
mod animal_love_cause_tests;

#[cfg(test)]
mod carrier_inventory_tests;

/// Added controls (H192): the sulfur cube's saved archetype attributes are
/// its map's base and permanent modifiers, replacing a stale entry of the
/// same id once, never its transient modifiers.
#[cfg(test)]
mod sulfur_attribute_save_tests;

#[cfg(test)]
mod mob_hidden_speed_tests;

#[cfg(test)]
mod mob_effect_amplifier_codec;

#[cfg(test)]
mod camel_inherited_saved_tests;

#[cfg(test)]
mod equine_temper_preservation_tests;

/// Leaf `FamilyCodec` bodies for the families whose fields this file owns: each reads and writes only its `OWNS` keys.
mod leaf_codecs {
    use super::{
        Compound, Tag, canonical_component_tag, clamp_loaded_position, float, item_from_nbt,
        number, read_doubles, text,
    };
    use crate::{
        entities::ItemEntity,
        nbt_path::int_value,
        store::codec::{Decoded, FamilyCodec},
    };
    use mod_api::{Billboard, ItemDisplayContext, TextAlignment};

    fn int(tag: &Compound, key: &str) -> Option<i32> {
        tag.get_str(key).and_then(int_value)
    }
    fn short(tag: &Compound, key: &str) -> Option<i16> {
        int(tag, key).map(|v| v as i16)
    }
    fn byte(tag: &Compound, key: &str) -> Option<i8> {
        int(tag, key).map(|v| v as i8)
    }
    fn long(tag: &Compound, key: &str) -> Option<i64> {
        number(tag.get_str(key))
    }
    fn single(tag: &Compound, key: &str) -> Option<f32> {
        float(tag.get_str(key)).map(|v| v as f32)
    }
    fn double(tag: &Compound, key: &str) -> Option<f64> {
        float(tag.get_str(key))
    }
    fn boolean(tag: &Compound, key: &str) -> Option<bool> {
        byte(tag, key).map(|v| v != 0)
    }
    fn string(tag: &Compound, key: &str) -> Option<String> {
        text(tag.get_str(key))
    }
    fn raw(tag: &Compound, key: &str) -> Option<Tag> {
        tag.get_str(key).cloned()
    }
    /// `Util.fixedSize` over `NbtOps.getIntStream`: a longer stream keeps its first `N`, a shorter one fails.
    fn ints<const N: usize>(tag: &Compound, key: &str) -> Option<[i32; N]> {
        sunrise_world::datafix::dynamic::as_int_stream(tag.get_str(key))?
            .get(..N)?
            .try_into()
            .ok()
    }

    fn set(out: &mut Compound, key: &str, value: Tag) {
        out.insert(key.into(), value);
    }
    fn set_some(out: &mut Compound, key: &str, value: Option<Tag>) {
        if let Some(value) = value {
            set(out, key, value);
        }
    }
    fn bool_tag(value: bool) -> Tag {
        Tag::Byte(i8::from(value))
    }
    /// `FloatTag.valueOf`: a zero, either sign, is the shared `+0.0`.
    fn float_tag(value: f32) -> Tag {
        Tag::Float(if value == 0.0 { 0 } else { value.to_bits() })
    }
    /// `DoubleTag.valueOf`: a zero, either sign, is the shared `+0.0`.
    fn double_tag(value: f64) -> Tag {
        Tag::Double(if value == 0.0 { 0 } else { value.to_bits() })
    }
    fn ints_tag(values: &[i32]) -> Tag {
        Tag::IntArray(values.to_vec())
    }

    const fn concat<const A: usize, const B: usize, const N: usize>(
        a: [&'static str; A],
        b: [&'static str; B],
    ) -> [&'static str; N] {
        assert!(A + B == N);
        let mut out = [""; N];
        let mut i = 0;
        while i < A {
            out[i] = a[i];
            i += 1;
        }
        while i < N {
            out[i] = b[i - A];
            i += 1;
        }
        out
    }

    /// `Entity`'s `invulnerable_time` (saved only while positive) and `Team`, which `Entity.load` reads and no save writes.
    #[derive(Clone, Debug, Default, PartialEq)]
    pub struct EntityExtras {
        pub invulnerable_time: i32,
        pub team: Option<String>,
    }

    impl EntityExtras {
        const KEYS: [&'static str; 2] = ["invulnerable_time", "Team"];

        fn read(tag: &Compound) -> Self {
            Self {
                invulnerable_time: int(tag, "invulnerable_time").unwrap_or(0),
                team: string(tag, "Team"),
            }
        }

        fn write(&self, out: &mut Compound) {
            if self.invulnerable_time > 0 {
                set(out, "invulnerable_time", Tag::Int(self.invulnerable_time));
            }
        }
    }

    macro_rules! leaf_codec {
        ($codec:ident, $fields:ty, $owns:expr) => {
            #[derive(Clone, Copy, Debug, Default)]
            pub struct $codec;

            impl FamilyCodec<$fields> for $codec {
                const OWNS: &'static [&'static str] = $owns;

                fn write_fields(value: &$fields, out: &mut Compound) {
                    value.write(out);
                }

                fn read_fields(tag: &Compound) -> Decoded<$fields> {
                    match <$fields>::read(tag) {
                        Some(mut value) => {
                            Self::finalize(&mut value);
                            Decoded::Known(value)
                        }
                        None => Decoded::Invalid,
                    }
                }

                fn finalize(value: &mut $fields) {
                    value.finalize();
                }
            }
        };
    }

    macro_rules! default_from_empty {
        ($($fields:ty),* $(,)?) => {
            $(impl Default for $fields {
                fn default() -> Self {
                    Self::read(&Compound::new()).expect("an empty compound reads as the vanilla defaults")
                }
            })*
        };
    }

    /// `EvokerFangs`: `Warmup` and the `Owner` reference.
    #[derive(Clone, Debug, PartialEq)]
    pub struct EvokerFangsFields {
        pub warmup: i32,
        pub owner: Option<[i32; 4]>,
        pub extras: EntityExtras,
    }

    impl EvokerFangsFields {
        fn read(tag: &Compound) -> Option<Self> {
            Some(Self {
                warmup: int(tag, "Warmup").unwrap_or(0),
                owner: ints(tag, "Owner"),
                extras: EntityExtras::read(tag),
            })
        }
        fn write(&self, out: &mut Compound) {
            set(out, "Warmup", Tag::Int(self.warmup));
            set_some(out, "Owner", self.owner.map(|o| ints_tag(&o)));
            self.extras.write(out);
        }
        fn finalize(&mut self) {}
    }
    leaf_codec!(
        EvokerFangsCodec,
        EvokerFangsFields,
        &["Warmup", "Owner", "invulnerable_time", "Team"]
    );

    /// `OminousItemSpawner`: its `item` as `ItemStack.CODEC` NBT (`None` is `ItemStack.EMPTY`) and `spawn_item_after_ticks`.
    #[derive(Clone, Debug, PartialEq)]
    pub struct OminousItemSpawnerFields {
        pub item: Option<Tag>,
        pub spawn_item_after_ticks: i64,
        pub extras: EntityExtras,
    }

    impl OminousItemSpawnerFields {
        fn read(tag: &Compound) -> Option<Self> {
            Some(Self {
                item: raw(tag, "item"),
                spawn_item_after_ticks: long(tag, "spawn_item_after_ticks").unwrap_or(0),
                extras: EntityExtras::read(tag),
            })
        }
        fn write(&self, out: &mut Compound) {
            set_some(out, "item", self.item.clone());
            set(
                out,
                "spawn_item_after_ticks",
                Tag::Long(self.spawn_item_after_ticks),
            );
            self.extras.write(out);
        }
        fn finalize(&mut self) {}
    }
    leaf_codec!(
        OminousItemSpawnerCodec,
        OminousItemSpawnerFields,
        &[
            "spawn_item_after_ticks",
            "item",
            "invulnerable_time",
            "Team",
        ]
    );

    /// `ItemEntity`: an entity whose `Item` does not decode is discarded on load, so it reads as `Invalid`.
    #[derive(Clone, Debug, PartialEq)]
    pub struct ItemEntityFields {
        pub item: Tag,
        pub age: i16,
        pub pickup_delay: i16,
        pub health: i16,
        pub owner: Option<[i32; 4]>,
        pub thrower: Option<[i32; 4]>,
        pub lifespan: i32,
        pub extras: EntityExtras,
    }

    impl ItemEntityFields {
        fn read(tag: &Compound) -> Option<Self> {
            let item = tag
                .get_str("Item")
                .filter(|item| item_from_nbt(item).is_some())?
                .clone();
            Some(Self {
                item,
                age: short(tag, "Age").unwrap_or(0),
                pickup_delay: short(tag, "PickupDelay").unwrap_or(0),
                health: short(tag, "Health").unwrap_or(5),
                owner: ints(tag, "Owner"),
                thrower: ints(tag, "Thrower"),
                lifespan: int(tag, "Lifespan").unwrap_or(ItemEntity::LIFETIME),
                extras: EntityExtras::read(tag),
            })
        }
        fn write(&self, out: &mut Compound) {
            set(out, "Health", Tag::Short(self.health));
            set(out, "Age", Tag::Short(self.age));
            set(out, "PickupDelay", Tag::Short(self.pickup_delay));
            set_some(out, "Thrower", self.thrower.map(|t| ints_tag(&t)));
            set_some(out, "Owner", self.owner.map(|o| ints_tag(&o)));
            set(out, "Item", self.item.clone());
            if self.lifespan != ItemEntity::LIFETIME {
                set(out, "Lifespan", Tag::Int(self.lifespan));
            }
            self.extras.write(out);
        }
        fn finalize(&mut self) {}
    }
    leaf_codec!(
        ItemEntityCodec,
        ItemEntityFields,
        &[
            "Item",
            "Age",
            "PickupDelay",
            "Health",
            "Owner",
            "Thrower",
            "Lifespan",
            "invulnerable_time",
            "Team",
        ]
    );

    /// `ExperienceOrb`: `Count` reads through `ExtraCodecs.POSITIVE_INT`, else 1.
    #[derive(Clone, Debug, PartialEq)]
    pub struct ExperienceOrbFields {
        pub health: i16,
        pub age: i16,
        pub value: i16,
        pub count: i32,
        pub extras: EntityExtras,
    }

    impl ExperienceOrbFields {
        fn read(tag: &Compound) -> Option<Self> {
            Some(Self {
                health: short(tag, "Health").unwrap_or(5),
                age: short(tag, "Age").unwrap_or(0),
                value: short(tag, "Value").unwrap_or(0),
                count: long(tag, "Count").map_or(1, |n| n as i32),
                extras: EntityExtras::read(tag),
            })
        }
        fn write(&self, out: &mut Compound) {
            set(out, "Health", Tag::Short(self.health));
            set(out, "Age", Tag::Short(self.age));
            set(out, "Value", Tag::Short(self.value));
            set(out, "Count", Tag::Int(self.count));
            self.extras.write(out);
        }
        fn finalize(&mut self) {
            if self.count < 1 {
                self.count = 1;
            }
        }
    }
    leaf_codec!(
        ExperienceOrbCodec,
        ExperienceOrbFields,
        &[
            "Health",
            "Age",
            "Value",
            "Count",
            "invulnerable_time",
            "Team",
        ]
    );

    /// `EndCrystal`: the `beam_target` block and `ShowBottom` (true when absent).
    #[derive(Clone, Debug, PartialEq)]
    pub struct EndCrystalFields {
        pub beam_target: Option<[i32; 3]>,
        pub show_bottom: bool,
        pub extras: EntityExtras,
    }

    impl EndCrystalFields {
        fn read(tag: &Compound) -> Option<Self> {
            Some(Self {
                beam_target: ints(tag, "beam_target"),
                show_bottom: boolean(tag, "ShowBottom").unwrap_or(true),
                extras: EntityExtras::read(tag),
            })
        }
        fn write(&self, out: &mut Compound) {
            set_some(out, "beam_target", self.beam_target.map(|p| ints_tag(&p)));
            set(out, "ShowBottom", bool_tag(self.show_bottom));
            self.extras.write(out);
        }
        fn finalize(&mut self) {}
    }
    leaf_codec!(
        EndCrystalCodec,
        EndCrystalFields,
        &["ShowBottom", "beam_target", "invulnerable_time", "Team"]
    );

    /// `AreaEffectCloud`: `custom_particle` and `potion_contents` stay their codecs' NBT.
    #[derive(Clone, Debug, PartialEq)]
    pub struct AreaEffectCloudFields {
        pub age: i32,
        pub duration: i32,
        pub wait_time: i32,
        pub reapplication_delay: i32,
        pub duration_on_use: i32,
        pub radius_on_use: f32,
        pub radius_per_tick: f32,
        pub radius: f32,
        pub owner: Option<[i32; 4]>,
        pub custom_particle: Option<Tag>,
        pub potion_contents: Option<Tag>,
        pub potion_duration_scale: f32,
        pub extras: EntityExtras,
    }

    impl AreaEffectCloudFields {
        fn read(tag: &Compound) -> Option<Self> {
            Some(Self {
                age: int(tag, "Age").unwrap_or(0),
                duration: int(tag, "Duration").unwrap_or(-1),
                wait_time: int(tag, "WaitTime").unwrap_or(20),
                reapplication_delay: int(tag, "ReapplicationDelay").unwrap_or(20),
                duration_on_use: int(tag, "DurationOnUse").unwrap_or(0),
                radius_on_use: single(tag, "RadiusOnUse").unwrap_or(0.0),
                radius_per_tick: single(tag, "RadiusPerTick").unwrap_or(0.0),
                radius: single(tag, "Radius").unwrap_or(3.0),
                owner: ints(tag, "Owner"),
                custom_particle: raw(tag, "custom_particle"),
                potion_contents: raw(tag, "potion_contents"),
                potion_duration_scale: single(tag, "potion_duration_scale").unwrap_or(1.0),
                extras: EntityExtras::read(tag),
            })
        }
        fn write(&self, out: &mut Compound) {
            set(out, "Age", Tag::Int(self.age));
            set(out, "Duration", Tag::Int(self.duration));
            set(out, "WaitTime", Tag::Int(self.wait_time));
            set(
                out,
                "ReapplicationDelay",
                Tag::Int(self.reapplication_delay),
            );
            set(out, "DurationOnUse", Tag::Int(self.duration_on_use));
            set(out, "RadiusOnUse", float_tag(self.radius_on_use));
            set(out, "RadiusPerTick", float_tag(self.radius_per_tick));
            set(out, "Radius", float_tag(self.radius));
            set_some(out, "custom_particle", self.custom_particle.clone());
            set_some(out, "Owner", self.owner.map(|o| ints_tag(&o)));
            set_some(out, "potion_contents", self.potion_contents.clone());
            if self.potion_duration_scale != 1.0 {
                set(
                    out,
                    "potion_duration_scale",
                    float_tag(self.potion_duration_scale),
                );
            }
            self.extras.write(out);
        }
        /// `AreaEffectCloud.setRadius`: `Mth.clamp(radius, 0, 32)`, which keeps a NaN.
        fn finalize(&mut self) {
            self.radius = self.radius.clamp(0.0, 32.0);
        }
    }
    leaf_codec!(
        AreaEffectCloudCodec,
        AreaEffectCloudFields,
        &[
            "Age",
            "Duration",
            "WaitTime",
            "ReapplicationDelay",
            "DurationOnUse",
            "RadiusOnUse",
            "RadiusPerTick",
            "Radius",
            "Owner",
            "custom_particle",
            "potion_contents",
            "potion_duration_scale",
            "invulnerable_time",
            "Team",
        ]
    );

    /// The ender dragon's own keys: `Health` and `DragonPhase` are `None` when the save has none (max health, the constructor's phase).
    #[derive(Clone, Debug, PartialEq)]
    pub struct EnderDragonFields {
        pub health: Option<f32>,
        pub phase: Option<i32>,
        pub death_time: i32,
        pub persistence_required: bool,
        pub no_ai: bool,
        pub left_handed: bool,
        pub sitting_damage_received: f32,
        pub equipment: Option<Tag>,
        pub attributes: Option<Tag>,
        pub extras: EntityExtras,
    }

    impl EnderDragonFields {
        const PHASE_COUNT: i32 = 11;
        const HOLDING_PATTERN: i32 = 0;

        fn read(tag: &Compound) -> Option<Self> {
            Some(Self {
                health: single(tag, "Health"),
                phase: int(tag, "DragonPhase"),
                death_time: int(tag, "DragonDeathTime").unwrap_or(0),
                persistence_required: boolean(tag, "PersistenceRequired").unwrap_or(false),
                no_ai: boolean(tag, "NoAI").unwrap_or(false),
                left_handed: boolean(tag, "LeftHanded").unwrap_or(false),
                sitting_damage_received: single(tag, "sitting_damage_received").unwrap_or(0.0),
                equipment: raw(tag, "equipment"),
                attributes: raw(tag, "attributes"),
                extras: EntityExtras::read(tag),
            })
        }
        fn write(&self, out: &mut Compound) {
            set_some(out, "Health", self.health.map(float_tag));
            set_some(out, "attributes", self.attributes.clone());
            set_some(out, "equipment", self.equipment.clone());
            set(
                out,
                "PersistenceRequired",
                bool_tag(self.persistence_required),
            );
            set(out, "LeftHanded", bool_tag(self.left_handed));
            if self.no_ai {
                set(out, "NoAI", bool_tag(true));
            }
            set_some(out, "DragonPhase", self.phase.map(Tag::Int));
            set(out, "DragonDeathTime", Tag::Int(self.death_time));
            set(
                out,
                "sitting_damage_received",
                float_tag(self.sitting_damage_received),
            );
            self.extras.write(out);
        }
        /// `EnderDragonPhase.getById`: an id outside the phase table is `HOLDING_PATTERN`.
        fn finalize(&mut self) {
            if let Some(phase) = &mut self.phase
                && !(0..Self::PHASE_COUNT).contains(phase)
            {
                *phase = Self::HOLDING_PATTERN;
            }
        }
    }
    leaf_codec!(
        EnderDragonCodec,
        EnderDragonFields,
        &[
            "Health",
            "DragonPhase",
            "DragonDeathTime",
            "PersistenceRequired",
            "NoAI",
            "LeftHanded",
            "sitting_damage_received",
            "equipment",
            "attributes",
            "invulnerable_time",
            "Team",
        ]
    );

    /// `EyeOfEnder`: its `Item` NBT; `None` is the default ender eye the caller supplies.
    #[derive(Clone, Debug, PartialEq)]
    pub struct EyeOfEnderFields {
        pub item: Option<Tag>,
        pub extras: EntityExtras,
    }

    impl EyeOfEnderFields {
        fn read(tag: &Compound) -> Option<Self> {
            Some(Self {
                item: raw(tag, "Item"),
                extras: EntityExtras::read(tag),
            })
        }
        fn write(&self, out: &mut Compound) {
            set_some(out, "Item", self.item.clone());
            self.extras.write(out);
        }
        fn finalize(&mut self) {}
    }
    leaf_codec!(
        EyeOfEnderCodec,
        EyeOfEnderFields,
        &["Item", "invulnerable_time", "Team"]
    );

    /// `Interaction`: its box (1 by 1 when absent), the `PlayerAction` NBT of the last `attack` and `interaction`, and `response`.
    #[derive(Clone, Debug, PartialEq)]
    pub struct InteractionFields {
        pub width: f32,
        pub height: f32,
        pub attack: Option<Tag>,
        pub interaction: Option<Tag>,
        pub response: bool,
        pub extras: EntityExtras,
    }

    impl InteractionFields {
        fn read(tag: &Compound) -> Option<Self> {
            Some(Self {
                width: single(tag, "width").unwrap_or(1.0),
                height: single(tag, "height").unwrap_or(1.0),
                attack: raw(tag, "attack"),
                interaction: raw(tag, "interaction"),
                response: boolean(tag, "response").unwrap_or(false),
                extras: EntityExtras::read(tag),
            })
        }
        fn write(&self, out: &mut Compound) {
            set(out, "width", float_tag(self.width));
            set(out, "height", float_tag(self.height));
            set_some(out, "attack", self.attack.clone());
            set_some(out, "interaction", self.interaction.clone());
            set(out, "response", bool_tag(self.response));
            self.extras.write(out);
        }
        fn finalize(&mut self) {}
    }
    leaf_codec!(
        InteractionCodec,
        InteractionFields,
        &[
            "width",
            "height",
            "attack",
            "interaction",
            "response",
            "invulnerable_time",
            "Team",
        ]
    );

    const DISPLAY_OWNS: [&str; 14] = [
        "transformation",
        "billboard",
        "brightness",
        "start_interpolation",
        "interpolation_duration",
        "teleport_duration",
        "view_range",
        "shadow_radius",
        "shadow_strength",
        "width",
        "height",
        "glow_color_override",
        "invulnerable_time",
        "Team",
    ];
    const TEXT_DISPLAY_OWNS: [&str; 22] = concat(
        DISPLAY_OWNS,
        [
            "text",
            "line_width",
            "background",
            "text_opacity",
            "shadow",
            "see_through",
            "default_background",
            "alignment",
        ],
    );
    const BLOCK_DISPLAY_OWNS: [&str; 15] = concat(DISPLAY_OWNS, ["block_state"]);
    const ITEM_DISPLAY_OWNS: [&str; 16] = concat(DISPLAY_OWNS, ["item", "item_display"]);

    /// `Display`: `transformation` and `brightness` stay their codecs' NBT; `start_interpolation` is read, never saved.
    #[derive(Clone, Debug, PartialEq)]
    pub struct DisplayFields {
        pub transformation: Option<Tag>,
        pub billboard: Billboard,
        pub brightness: Option<Tag>,
        pub start_interpolation: i32,
        pub interpolation_duration: i32,
        pub teleport_duration: i32,
        pub view_range: f32,
        pub shadow_radius: f32,
        pub shadow_strength: f32,
        pub width: f32,
        pub height: f32,
        pub glow_color_override: i32,
        pub extras: EntityExtras,
    }

    impl DisplayFields {
        const MAX_TELEPORT_DURATION: i32 = 59;

        fn read(tag: &Compound) -> Option<Self> {
            Some(Self {
                transformation: raw(tag, "transformation"),
                billboard: string(tag, "billboard")
                    .and_then(|name| Billboard::from_name(&name))
                    .unwrap_or(Billboard::Fixed),
                brightness: raw(tag, "brightness"),
                start_interpolation: int(tag, "start_interpolation").unwrap_or(0),
                interpolation_duration: int(tag, "interpolation_duration").unwrap_or(0),
                teleport_duration: int(tag, "teleport_duration").unwrap_or(0),
                view_range: single(tag, "view_range").unwrap_or(1.0),
                shadow_radius: single(tag, "shadow_radius").unwrap_or(0.0),
                shadow_strength: single(tag, "shadow_strength").unwrap_or(1.0),
                width: single(tag, "width").unwrap_or(0.0),
                height: single(tag, "height").unwrap_or(0.0),
                glow_color_override: int(tag, "glow_color_override").unwrap_or(-1),
                extras: EntityExtras::read(tag),
            })
        }
        fn write(&self, out: &mut Compound) {
            set_some(out, "transformation", self.transformation.clone());
            set(out, "billboard", Tag::String(self.billboard.name().into()));
            set(
                out,
                "interpolation_duration",
                Tag::Int(self.interpolation_duration),
            );
            set(out, "teleport_duration", Tag::Int(self.teleport_duration));
            set(out, "view_range", float_tag(self.view_range));
            set(out, "shadow_radius", float_tag(self.shadow_radius));
            set(out, "shadow_strength", float_tag(self.shadow_strength));
            set(out, "width", float_tag(self.width));
            set(out, "height", float_tag(self.height));
            set(
                out,
                "glow_color_override",
                Tag::Int(self.glow_color_override),
            );
            set_some(out, "brightness", self.brightness.clone());
            self.extras.write(out);
        }
        /// `Display.readAdditionalSaveData`: `Mth.clamp(teleport_duration, 0, 59)`.
        fn finalize(&mut self) {
            self.teleport_duration = self.teleport_duration.clamp(0, Self::MAX_TELEPORT_DURATION);
        }
    }
    leaf_codec!(DisplayCodec, DisplayFields, &DISPLAY_OWNS);

    /// `Display.TextDisplay`: `text` is its component re-encoded as `ComponentSerialization.CODEC` writes it; the three style flags and the alignment are separate keys.
    #[derive(Clone, Debug, PartialEq)]
    pub struct TextDisplayFields {
        pub display: DisplayFields,
        pub text: Option<Tag>,
        pub line_width: i32,
        pub background: i32,
        pub text_opacity: i8,
        pub shadow: bool,
        pub see_through: bool,
        pub default_background: bool,
        pub alignment: TextAlignment,
    }

    impl TextDisplayFields {
        const DEFAULT_BACKGROUND: i32 = 0x4000_0000;

        fn read(tag: &Compound) -> Option<Self> {
            Some(Self {
                display: DisplayFields::read(tag)?,
                text: tag.get_str("text").and_then(canonical_component_tag),
                line_width: int(tag, "line_width").unwrap_or(200),
                background: int(tag, "background").unwrap_or(Self::DEFAULT_BACKGROUND),
                text_opacity: byte(tag, "text_opacity").unwrap_or(-1),
                shadow: boolean(tag, "shadow").unwrap_or(false),
                see_through: boolean(tag, "see_through").unwrap_or(false),
                default_background: boolean(tag, "default_background").unwrap_or(false),
                alignment: match string(tag, "alignment").as_deref() {
                    Some("left") => TextAlignment::Left,
                    Some("right") => TextAlignment::Right,
                    _ => TextAlignment::Center,
                },
            })
        }
        fn write(&self, out: &mut Compound) {
            self.display.write(out);
            set_some(out, "text", self.text.clone());
            set(out, "line_width", Tag::Int(self.line_width));
            set(out, "background", Tag::Int(self.background));
            set(out, "text_opacity", Tag::Byte(self.text_opacity));
            set(out, "shadow", bool_tag(self.shadow));
            set(out, "see_through", bool_tag(self.see_through));
            set(out, "default_background", bool_tag(self.default_background));
            set(out, "alignment", Tag::String(self.alignment.name().into()));
        }
        fn finalize(&mut self) {
            self.display.finalize();
        }
    }
    leaf_codec!(TextDisplayCodec, TextDisplayFields, &TEXT_DISPLAY_OWNS);

    /// `Display.BlockDisplay`: its `block_state` NBT; `None` is air.
    #[derive(Clone, Debug, PartialEq)]
    pub struct BlockDisplayFields {
        pub display: DisplayFields,
        pub block_state: Option<Tag>,
    }

    impl BlockDisplayFields {
        fn read(tag: &Compound) -> Option<Self> {
            Some(Self {
                display: DisplayFields::read(tag)?,
                block_state: raw(tag, "block_state"),
            })
        }
        fn write(&self, out: &mut Compound) {
            self.display.write(out);
            set_some(out, "block_state", self.block_state.clone());
        }
        fn finalize(&mut self) {
            self.display.finalize();
        }
    }
    leaf_codec!(BlockDisplayCodec, BlockDisplayFields, &BLOCK_DISPLAY_OWNS);

    /// `Display.ItemDisplay`: its `item` NBT (`None` is `ItemStack.EMPTY`) and `item_display` transform.
    #[derive(Clone, Debug, PartialEq)]
    pub struct ItemDisplayFields {
        pub display: DisplayFields,
        pub item: Option<Tag>,
        pub item_display: ItemDisplayContext,
    }

    impl ItemDisplayFields {
        fn read(tag: &Compound) -> Option<Self> {
            Some(Self {
                display: DisplayFields::read(tag)?,
                item: raw(tag, "item"),
                item_display: string(tag, "item_display")
                    .and_then(|name| ItemDisplayContext::from_name(&name))
                    .unwrap_or(ItemDisplayContext::None),
            })
        }
        fn write(&self, out: &mut Compound) {
            self.display.write(out);
            set_some(out, "item", self.item.clone());
            set(
                out,
                "item_display",
                Tag::String(self.item_display.name().into()),
            );
        }
        fn finalize(&mut self) {
            self.display.finalize();
        }
    }
    leaf_codec!(ItemDisplayCodec, ItemDisplayFields, &ITEM_DISPLAY_OWNS);

    /// Every minecart subclass's keys; a key the save lacks stays `None`, so each kind writes only its own.
    #[derive(Clone, Debug, Default, PartialEq)]
    pub struct MinecartFields {
        pub items: Option<Tag>,
        pub custom_display_tile: Option<bool>,
        pub display_state: Option<Tag>,
        pub display_offset: Option<i32>,
        pub tracked_movements: Option<Tag>,
        pub command: Option<String>,
        pub last_output: Option<Tag>,
        pub success_count: Option<i32>,
        pub track_output: Option<bool>,
        pub fuel: Option<i16>,
        pub push_x: Option<f64>,
        pub push_z: Option<f64>,
        pub enabled: Option<bool>,
        pub transfer_cooldown: Option<i32>,
        pub loot_table: Option<String>,
        pub loot_table_seed: Option<i64>,
        pub spawn_data: Option<Tag>,
        pub spawn_count: Option<i16>,
        pub spawn_range: Option<i16>,
        pub delay: Option<i16>,
        pub min_spawn_delay: Option<i16>,
        pub max_spawn_delay: Option<i16>,
        pub max_nearby_entities: Option<i16>,
        pub required_player_range: Option<i16>,
        pub extras: EntityExtras,
    }

    impl MinecartFields {
        fn read(tag: &Compound) -> Option<Self> {
            Some(Self {
                items: raw(tag, "Items"),
                custom_display_tile: boolean(tag, "CustomDisplayTile"),
                display_state: raw(tag, "DisplayState"),
                display_offset: int(tag, "DisplayOffset"),
                tracked_movements: raw(tag, "TrackedMovements"),
                command: string(tag, "Command"),
                last_output: raw(tag, "LastOutput"),
                success_count: int(tag, "SuccessCount"),
                track_output: boolean(tag, "TrackOutput"),
                fuel: short(tag, "Fuel"),
                push_x: double(tag, "PushX"),
                push_z: double(tag, "PushZ"),
                enabled: boolean(tag, "Enabled"),
                transfer_cooldown: int(tag, "TransferCooldown"),
                loot_table: string(tag, "LootTable"),
                loot_table_seed: long(tag, "LootTableSeed"),
                spawn_data: raw(tag, "SpawnData"),
                spawn_count: short(tag, "SpawnCount"),
                spawn_range: short(tag, "SpawnRange"),
                delay: short(tag, "Delay"),
                min_spawn_delay: short(tag, "MinSpawnDelay"),
                max_spawn_delay: short(tag, "MaxSpawnDelay"),
                max_nearby_entities: short(tag, "MaxNearbyEntities"),
                required_player_range: short(tag, "RequiredPlayerRange"),
                extras: EntityExtras::read(tag),
            })
        }
        fn write(&self, out: &mut Compound) {
            let as_short = |v: Option<i16>| v.map(Tag::Short);
            set_some(
                out,
                "CustomDisplayTile",
                self.custom_display_tile.map(bool_tag),
            );
            set_some(out, "DisplayState", self.display_state.clone());
            set_some(out, "DisplayOffset", self.display_offset.map(Tag::Int));
            set_some(out, "TrackedMovements", self.tracked_movements.clone());
            set_some(
                out,
                "LootTable",
                self.loot_table.as_deref().map(|t| Tag::String(t.into())),
            );
            set_some(out, "LootTableSeed", self.loot_table_seed.map(Tag::Long));
            set_some(out, "Items", self.items.clone());
            set_some(
                out,
                "Command",
                self.command.as_deref().map(|c| Tag::String(c.into())),
            );
            set_some(out, "SuccessCount", self.success_count.map(Tag::Int));
            set_some(out, "LastOutput", self.last_output.clone());
            set_some(out, "TrackOutput", self.track_output.map(bool_tag));
            set_some(out, "PushX", self.push_x.map(double_tag));
            set_some(out, "PushZ", self.push_z.map(double_tag));
            set_some(out, "Fuel", as_short(self.fuel));
            set_some(out, "Enabled", self.enabled.map(bool_tag));
            set_some(
                out,
                "TransferCooldown",
                self.transfer_cooldown.map(Tag::Int),
            );
            set_some(out, "Delay", as_short(self.delay));
            set_some(out, "MinSpawnDelay", as_short(self.min_spawn_delay));
            set_some(out, "MaxSpawnDelay", as_short(self.max_spawn_delay));
            set_some(out, "SpawnCount", as_short(self.spawn_count));
            set_some(out, "MaxNearbyEntities", as_short(self.max_nearby_entities));
            set_some(
                out,
                "RequiredPlayerRange",
                as_short(self.required_player_range),
            );
            set_some(out, "SpawnRange", as_short(self.spawn_range));
            set_some(out, "SpawnData", self.spawn_data.clone());
            self.extras.write(out);
        }
        fn finalize(&mut self) {}
    }
    leaf_codec!(
        MinecartCodec,
        MinecartFields,
        &[
            "Items",
            "CustomDisplayTile",
            "DisplayState",
            "DisplayOffset",
            "TrackedMovements",
            "Command",
            "LastOutput",
            "SuccessCount",
            "TrackOutput",
            "Fuel",
            "PushX",
            "PushZ",
            "Enabled",
            "TransferCooldown",
            "LootTable",
            "LootTableSeed",
            "SpawnData",
            "SpawnCount",
            "SpawnRange",
            "Delay",
            "MinSpawnDelay",
            "MaxSpawnDelay",
            "MaxNearbyEntities",
            "RequiredPlayerRange",
            "invulnerable_time",
            "Team",
        ]
    );

    /// `LeashFenceKnotEntity` saves nothing of its own: its block is `BlockPos.containing` the clamped loaded `Pos`, and a stale `block_pos` is consumed.
    #[derive(Clone, Debug, PartialEq)]
    pub struct LeashKnotFields {
        pub block_pos: [i32; 3],
        pub extras: EntityExtras,
    }

    impl LeashKnotFields {
        fn read(tag: &Compound) -> Option<Self> {
            let [x, y, z] = read_doubles::<3>(tag.get_str("Pos")).unwrap_or([0.0; 3]);
            let pos = clamp_loaded_position(super::Vec3::new(x, y, z));
            Some(Self {
                block_pos: [pos.x, pos.y, pos.z].map(|v| v.floor() as i32),
                extras: EntityExtras::read(tag),
            })
        }
        fn write(&self, out: &mut Compound) {
            self.extras.write(out);
        }
        fn finalize(&mut self) {}

        /// `LeashFenceKnotEntity.recalculateBoundingBox`: the knot sits at its block's x/z centre, 0.375 up.
        pub fn position(&self) -> super::Vec3 {
            let [x, y, z] = self.block_pos.map(f64::from);
            super::Vec3::new(x + 0.5, y + 0.375, z + 0.5)
        }
    }
    leaf_codec!(
        LeashKnotCodec,
        LeashKnotFields,
        &["block_pos", "invulnerable_time", "Team"]
    );

    /// A family that saves only `Entity`'s keys (`LightningBolt`, `FishingHook`, the unmodelled kinds).
    #[derive(Clone, Debug, Default, PartialEq)]
    pub struct EntityOnlyFields {
        pub extras: EntityExtras,
    }

    impl EntityOnlyFields {
        fn read(tag: &Compound) -> Option<Self> {
            Some(Self {
                extras: EntityExtras::read(tag),
            })
        }
        fn write(&self, out: &mut Compound) {
            self.extras.write(out);
        }
        fn finalize(&mut self) {}
    }
    pub type LightningBoltFields = EntityOnlyFields;
    pub type FishingHookFields = EntityOnlyFields;
    pub type OtherEntityFields = EntityOnlyFields;
    leaf_codec!(LightningBoltCodec, LightningBoltFields, &EntityExtras::KEYS);
    leaf_codec!(FishingHookCodec, FishingHookFields, &EntityExtras::KEYS);
    leaf_codec!(OtherEntityCodec, OtherEntityFields, &EntityExtras::KEYS);

    default_from_empty!(
        EvokerFangsFields,
        OminousItemSpawnerFields,
        ExperienceOrbFields,
        EndCrystalFields,
        AreaEffectCloudFields,
        EnderDragonFields,
        EyeOfEnderFields,
        InteractionFields,
        DisplayFields,
        TextDisplayFields,
        BlockDisplayFields,
        ItemDisplayFields,
        LeashKnotFields,
    );

    /// The `OWNS` keys of the leaf codec this file holds for `kind`; `None` for kinds whose codec lives in a sibling module.
    pub fn known_keys_for_kind(kind: &str) -> Option<&'static [&'static str]> {
        let kind = kind.strip_prefix("minecraft:").unwrap_or(kind);
        Some(match kind {
            "evoker_fangs" => EvokerFangsCodec::OWNS,
            "ominous_item_spawner" => OminousItemSpawnerCodec::OWNS,
            "item" => ItemEntityCodec::OWNS,
            "experience_orb" => ExperienceOrbCodec::OWNS,
            "end_crystal" => EndCrystalCodec::OWNS,
            "area_effect_cloud" => AreaEffectCloudCodec::OWNS,
            "ender_dragon" => EnderDragonCodec::OWNS,
            "eye_of_ender" => EyeOfEnderCodec::OWNS,
            "interaction" => InteractionCodec::OWNS,
            "text_display" => TextDisplayCodec::OWNS,
            "block_display" => BlockDisplayCodec::OWNS,
            "item_display" => ItemDisplayCodec::OWNS,
            "minecart"
            | "chest_minecart"
            | "command_block_minecart"
            | "furnace_minecart"
            | "hopper_minecart"
            | "spawner_minecart"
            | "tnt_minecart" => MinecartCodec::OWNS,
            "lightning_bolt" => LightningBoltCodec::OWNS,
            "leash_knot" => LeashKnotCodec::OWNS,
            "fishing_bobber" => FishingHookCodec::OWNS,
            "marker" | "mannequin" | "player" => OtherEntityCodec::OWNS,
            _ => return None,
        })
    }
}
pub use leaf_codecs::{
    AreaEffectCloudCodec, AreaEffectCloudFields, BlockDisplayCodec, BlockDisplayFields,
    DisplayCodec, DisplayFields, EndCrystalCodec, EndCrystalFields, EnderDragonCodec,
    EnderDragonFields, EntityExtras, EntityOnlyFields, EvokerFangsCodec, EvokerFangsFields,
    ExperienceOrbCodec, ExperienceOrbFields, EyeOfEnderCodec, EyeOfEnderFields, FishingHookCodec,
    FishingHookFields, InteractionCodec, InteractionFields, ItemDisplayCodec, ItemDisplayFields,
    ItemEntityCodec, ItemEntityFields, LeashKnotCodec, LeashKnotFields, LightningBoltCodec,
    LightningBoltFields, MinecartCodec, MinecartFields, OminousItemSpawnerCodec,
    OminousItemSpawnerFields, OtherEntityCodec, OtherEntityFields, TextDisplayCodec,
    TextDisplayFields, known_keys_for_kind,
};
