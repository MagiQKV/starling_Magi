use crate::game::{
    commands_common::Target, entity_memory::EntityMemory, native_entity_refs_common::store_family,
};
use mod_api::EntityId;
use sunrise_sim::store::{
    entity_store::{EntityStore, RuntimeBits, ServerEdit, SyncBits},
    key::EntityKey,
    level_lifetime::LevelInstance,
    occupant::ServerOccupant,
};

#[derive(Clone)]
pub struct ReleasedDeath {
    pub level: LevelInstance,
    pub key: EntityKey,
    pub id: u32,
    pub died: bool,
    pub credit: Option<crate::game::combat_common::PlayerCredit>,
    pub lead_killer: Option<(u128, crate::game::Dim)>,
    pub love: Option<Option<u32>>,
}

struct DebugPlayerCredit(crate::game::combat_common::PlayerCredit);

impl std::fmt::Debug for DebugPlayerCredit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("PlayerCredit").field(&self.0.0).finish()
    }
}

impl std::fmt::Debug for ReleasedDeath {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ReleasedDeath")
            .field("level", &self.level)
            .field("key", &self.key)
            .field("id", &self.id)
            .field("died", &self.died)
            .field("credit", &self.credit.map(DebugPlayerCredit))
            .field("lead_killer", &self.lead_killer)
            .field("love", &self.love)
            .finish()
    }
}

impl PartialEq for ReleasedDeath {
    fn eq(&self, other: &Self) -> bool {
        self.level == other.level
            && self.key == other.key
            && self.id == other.id
            && self.died == other.died
            && self.credit.map(|c| c.0) == other.credit.map(|c| c.0)
            && self.lead_killer == other.lead_killer
            && self.love == other.love
    }
}

impl Eq for ReleasedDeath {}

#[inline]
pub fn resolve_entity_key(store: &EntityStore<ServerOccupant>, id: u32) -> Option<EntityKey> {
    store.by_id(EntityId::new(id)?)?.entity_key()
}

#[inline]
pub fn resolve_target_key(
    store: &EntityStore<ServerOccupant>,
    target: &Target,
) -> Option<EntityKey> {
    let family = target.family()?;
    let id = target.entity_id()?;
    let key = resolve_entity_key(store, id)?;
    let base = store.base(key)?;
    (store_family(base.kind) == Some(family)).then_some(key)
}

#[inline]
pub fn has_life_bit(store: &EntityStore<ServerOccupant>, key: EntityKey, bit: u16) -> bool {
    store.runtime(key).is_some_and(|bits| bits.has_life(bit))
}

#[inline]
pub fn is_transient(store: &EntityStore<ServerOccupant>, key: EntityKey) -> bool {
    has_life_bit(store, key, RuntimeBits::TRANSIENT)
}

#[inline]
pub fn is_transient_id(store: &EntityStore<ServerOccupant>, id: u32) -> bool {
    resolve_entity_key(store, id).is_some_and(|key| is_transient(store, key))
}

#[inline]
pub fn set_transient(edit: &mut ServerEdit<'_>, key: EntityKey, on: bool) -> bool {
    if on {
        edit.set_life_bits(key, RuntimeBits::TRANSIENT)
    } else {
        edit.clear_life_bits(key, RuntimeBits::TRANSIENT)
    }
}

pub fn is_score_destroyed(
    store: &EntityStore<ServerOccupant>,
    persist: &EntityMemory,
    id: u32,
) -> bool {
    if let Some(key) = resolve_entity_key(store, id) {
        return has_life_bit(store, key, RuntimeBits::SCORE_DESTROYED)
            || persist
                .released_score_destroyed
                .iter()
                .any(|&(entry_key, entry_id)| entry_key == key && entry_id == id);
    }
    persist
        .released_score_destroyed
        .iter()
        .any(|&(_, entry_id)| entry_id == id)
}

pub fn mark_score_destroyed(
    edit: &mut ServerEdit<'_>,
    persist: &mut EntityMemory,
    id: u32,
) -> bool {
    if let Some(key) = resolve_entity_key(edit.store(), id) {
        if has_life_bit(edit.store(), key, RuntimeBits::SCORE_DESTROYED) {
            return false;
        }
        return edit.set_life_bits(key, RuntimeBits::SCORE_DESTROYED);
    }
    if persist
        .released_score_destroyed
        .iter()
        .any(|&(_, entry_id)| entry_id == id)
    {
        return false;
    }
    persist
        .released_score_destroyed
        .push((EntityKey::from_parts(0, 0), id));
    true
}

pub fn clear_score_destroyed(edit: &mut ServerEdit<'_>, persist: &mut EntityMemory, id: u32) {
    if let Some(key) = resolve_entity_key(edit.store(), id) {
        edit.clear_life_bits(key, RuntimeBits::SCORE_DESTROYED);
    }
    persist
        .released_score_destroyed
        .retain(|&(_, entry_id)| entry_id != id);
}

pub fn release_score_destroyed(
    store: &EntityStore<ServerOccupant>,
    persist: &mut EntityMemory,
    key: EntityKey,
    id: u32,
) {
    if has_life_bit(store, key, RuntimeBits::SCORE_DESTROYED)
        && !persist
            .released_score_destroyed
            .iter()
            .any(|&(entry_key, entry_id)| entry_key == key && entry_id == id)
    {
        persist.released_score_destroyed.push((key, id));
    }
}

#[inline]
pub fn is_vehicle_notified(store: &EntityStore<ServerOccupant>, key: EntityKey) -> bool {
    has_life_bit(store, key, RuntimeBits::VEHICLE_NOTIFIED)
}

#[inline]
pub fn is_vehicle_notified_id(store: &EntityStore<ServerOccupant>, id: u32) -> bool {
    resolve_entity_key(store, id).is_some_and(|key| is_vehicle_notified(store, key))
}

pub fn mark_vehicle_notified(edit: &mut ServerEdit<'_>, id: u32) -> bool {
    let Some(key) = resolve_entity_key(edit.store(), id) else {
        return false;
    };
    if is_vehicle_notified(edit.store(), key) {
        return false;
    }
    edit.set_life_bits(key, RuntimeBits::VEHICLE_NOTIFIED)
}

pub fn take_vehicle_notified(edit: &mut ServerEdit<'_>, id: u32) -> bool {
    let Some(key) = resolve_entity_key(edit.store(), id) else {
        return false;
    };
    if !is_vehicle_notified(edit.store(), key) {
        return false;
    }
    edit.clear_life_bits(key, RuntimeBits::VEHICLE_NOTIFIED)
}

pub fn is_preparing_vehicle_removal(
    store: &EntityStore<ServerOccupant>,
    persist: &EntityMemory,
    target: &Target,
) -> bool {
    resolve_target_key(store, target)
        .is_some_and(|key| has_life_bit(store, key, RuntimeBits::PREPARING))
        || persist.preparing_vehicle_stack.contains(target)
}

pub fn enter_preparing_vehicle_removal(
    edit: &mut ServerEdit<'_>,
    persist: &mut EntityMemory,
    target: Target,
) -> bool {
    if is_preparing_vehicle_removal(edit.store(), persist, &target) {
        return false;
    }
    if let Some(key) = resolve_target_key(edit.store(), &target) {
        return edit.set_life_bits(key, RuntimeBits::PREPARING);
    }
    persist.preparing_vehicle_stack.push(target);
    true
}

pub fn leave_preparing_vehicle_removal(
    edit: &mut ServerEdit<'_>,
    persist: &mut EntityMemory,
    target: &Target,
) {
    if let Some(key) = resolve_target_key(edit.store(), target) {
        edit.clear_life_bits(key, RuntimeBits::PREPARING);
    }
    if let Some(pos) = persist
        .preparing_vehicle_stack
        .iter()
        .rposition(|entry| entry == target)
    {
        persist.preparing_vehicle_stack.remove(pos);
    }
}

pub fn is_destroying_vehicle(
    store: &EntityStore<ServerOccupant>,
    persist: &EntityMemory,
    target: &Target,
) -> bool {
    resolve_target_key(store, target)
        .is_some_and(|key| has_life_bit(store, key, RuntimeBits::DESTROYING))
        || persist.destroying_vehicle_stack.contains(target)
}

pub fn enter_destroying_vehicle(
    edit: &mut ServerEdit<'_>,
    persist: &mut EntityMemory,
    target: Target,
) -> bool {
    if is_destroying_vehicle(edit.store(), persist, &target) {
        return false;
    }
    if let Some(key) = resolve_target_key(edit.store(), &target) {
        return edit.set_life_bits(key, RuntimeBits::DESTROYING);
    }
    persist.destroying_vehicle_stack.push(target);
    true
}

pub fn leave_destroying_vehicle(
    edit: &mut ServerEdit<'_>,
    persist: &mut EntityMemory,
    target: &Target,
) {
    if let Some(key) = resolve_target_key(edit.store(), target) {
        edit.clear_life_bits(key, RuntimeBits::DESTROYING);
    }
    if let Some(pos) = persist
        .destroying_vehicle_stack
        .iter()
        .rposition(|entry| entry == target)
    {
        persist.destroying_vehicle_stack.remove(pos);
    }
}

pub fn is_removal_pending(
    store: &EntityStore<ServerOccupant>,
    persist: &EntityMemory,
    target: &Target,
) -> bool {
    if let Some(key) = resolve_target_key(store, target) {
        return has_life_bit(store, key, RuntimeBits::REMOVAL_PENDING)
            || persist.removals.iter().any(|&(entry, entry_key)| {
                entry == *target && entry_key.is_none_or(|ek| ek == key)
            });
    }
    persist.contains_removal(target)
}

pub fn mark_removal_pending(
    edit: &mut ServerEdit<'_>,
    persist: &mut EntityMemory,
    target: Target,
    key: Option<EntityKey>,
) -> bool {
    let already_bit =
        key.is_some_and(|k| has_life_bit(edit.store(), k, RuntimeBits::REMOVAL_PENDING));
    let already_queued =
        persist
            .removals
            .iter()
            .any(|&(entry, entry_key)| match (key, entry_key) {
                (Some(k), Some(ek)) => ek == k,
                _ => entry == target,
            });
    if let Some(key) = key {
        edit.set_life_bits(key, RuntimeBits::REMOVAL_PENDING);
    }
    if !already_bit {
        persist.push_removal(target, key);
    }
    !already_bit && !already_queued
}

pub fn clear_removal_pending(
    edit: &mut ServerEdit<'_>,
    persist: &mut EntityMemory,
    target: &Target,
    key: Option<EntityKey>,
) {
    if let Some(key) = key {
        edit.clear_life_bits(key, RuntimeBits::REMOVAL_PENDING);
    }
    persist.removals.retain(|&(entry, entry_key)| {
        let matches = match (key, entry_key) {
            (Some(k), Some(ek)) => ek == k,
            _ => entry == *target,
        };
        if matches
            && key.is_none()
            && let Some(stored_key) = entry_key
        {
            edit.clear_life_bits(stored_key, RuntimeBits::REMOVAL_PENDING);
        }
        !matches
    });
}

#[inline]
pub fn is_live_seen(store: &EntityStore<ServerOccupant>, key: EntityKey) -> bool {
    has_life_bit(store, key, RuntimeBits::LIVE_SEEN)
}

#[inline]
pub fn set_live_seen(edit: &mut ServerEdit<'_>, key: EntityKey, seen: bool) {
    if seen {
        edit.set_life_bits(key, RuntimeBits::LIVE_SEEN);
    } else {
        edit.clear_life_bits(key, RuntimeBits::LIVE_SEEN);
    }
}

#[inline]
pub fn is_target_visible(
    store: &EntityStore<ServerOccupant>,
    persist: &EntityMemory,
    target: &Target,
) -> bool {
    !is_removal_pending(store, persist, target) && !is_destroying_vehicle(store, persist, target)
}

#[inline]
pub fn request_sync_id(edit: &mut ServerEdit<'_>, id: u32, bits: SyncBits) -> bool {
    let Some(key) = resolve_entity_key(edit.store(), id) else {
        return false;
    };
    edit.request_sync(key, bits)
}
