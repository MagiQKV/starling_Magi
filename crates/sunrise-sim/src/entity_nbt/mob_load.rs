//! Mob NBT entry points: decode the position once before construction.
use super::*;
use crate::store::base::{DEFAULT_MAX_AIR, EntityBase};
use mod_api::EntityId;

/// The base, mob and synced slots a saved compound describes; without a `registry` a block-state field is left out.
pub fn mob_from_nbt(
    tag: &Tag,
    types: &HashMap<String, Arc<MobType>>,
    id: u32,
    registry: Option<&BlockRegistry>,
) -> Option<(EntityBase, Mob, MobSyncedWork)> {
    let kind = types.get(&kind(tag)?)?.clone();
    let position = loaded_mob_position(tag);
    let random = crate::mobs::entity_random(id, position);
    load_with_base(tag, kind, id, registry, random, true, None)
}

/// `mob_from_nbt` as `Entity.load` into `live`: the max health the tag omits stays.
pub fn mob_from_nbt_into(
    tag: &Tag,
    types: &HashMap<String, Arc<MobType>>,
    id: u32,
    registry: Option<&BlockRegistry>,
    live: Option<&Mob>,
) -> Option<(EntityBase, Mob, MobSyncedWork)> {
    let kind = types.get(&kind(tag)?)?.clone();
    let position = loaded_mob_position(tag);
    let random = crate::mobs::entity_random(id, position);
    load_with_base(tag, kind, id, registry, random, true, live)
}

/// `mob_from_nbt` for a mob that is only drawn, built as a client's copy so no mod part registers.
pub fn mob_from_nbt_remote(
    tag: &Tag,
    types: &HashMap<String, Arc<MobType>>,
    id: u32,
    registry: Option<&BlockRegistry>,
) -> Option<(EntityBase, Mob, MobSyncedWork)> {
    let kind = types.get(&kind(tag)?)?.clone();
    let position = loaded_mob_position(tag);
    let random = crate::mobs::entity_random(id, position);
    load_with_base(tag, kind, id, registry, random, false, None)
}

/// Decode a deferred server mob into the caller's provisional base, without mod dispatch.
pub fn mob_from_nbt_deferred(
    tag: &Tag,
    kind: Arc<MobType>,
    base: &mut EntityBase,
    registry: &BlockRegistry,
    random: sunrise_core::random::LegacyRandom,
) -> (Mob, MobSyncedWork) {
    mob_from_nbt_at(tag, kind, base, Some(registry), random, false, None)
}

fn loaded_mob_position(tag: &Tag) -> Vec3 {
    // Entity.load: an absent or undecodable Pos uses Vec3.ZERO.
    position(tag).unwrap_or(Vec3::ZERO)
}

fn load_with_base(
    tag: &Tag,
    kind: Arc<MobType>,
    id: u32,
    registry: Option<&BlockRegistry>,
    random: sunrise_core::random::LegacyRandom,
    authoritative: bool,
    live: Option<&Mob>,
) -> Option<(EntityBase, Mob, MobSyncedWork)> {
    let mut base = EntityBase::new(
        EntityId::new(id)?,
        kind.type_key,
        uuid(tag).unwrap_or_default(),
        loaded_mob_position(tag),
        DEFAULT_MAX_AIR,
    );
    let (mob, synced) =
        mob_from_nbt_at(tag, kind, &mut base, registry, random, authoritative, live);
    Some((base, mob, synced))
}

/// `mob_from_nbt` for a mob with its own random given (`Mob::with_random`).
pub fn mob_from_nbt_with_random(
    tag: &Tag,
    types: &HashMap<String, Arc<MobType>>,
    id: u32,
    registry: Option<&BlockRegistry>,
    random: sunrise_core::random::LegacyRandom,
) -> Option<(EntityBase, Mob, MobSyncedWork)> {
    let kind = types.get(&kind(tag)?)?.clone();
    load_with_base(tag, kind, id, registry, random, true, None)
}
