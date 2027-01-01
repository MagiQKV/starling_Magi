use crate::game::commands_common::Target;
use std::collections::{HashMap, HashSet};
use sunrise_core::{geometry::Vec3, nbt::Tag};

pub use crate::game::resident_memory::ReleasedDeath;

/// What Sunrise remembers about loaded entities to save them faithfully.
#[derive(Default)]
pub struct EntityMemory {
    /// Live entity (id, uuid) pairs tracked for scoreboard cleanup on destruction.
    pub scored_entities: Vec<(u32, [i32; 4])>,
    /// Mount notifications currently on the callback stack, keyed by object IDs.
    pub mount_notifications: Vec<(u32, u32, bool)>,
    pub preparing_vehicle_stack: Vec<Target>,
    pub destroying_vehicle_stack: Vec<Target>,
    pub released_deaths: Vec<ReleasedDeath>,
    pub released_score_destroyed: Vec<(sunrise_sim::store::key::EntityKey, u32)>,
    /// Entities of types Sunrise does not simulate, kept per chunk and written back unchanged.
    pub unknown: HashMap<(i32, i32), Vec<Tag>>,
    /// Entity sections loaded before their terrain for a save; owned until unload so a save can clear a departed row.
    pub hidden_entity_sections: HashSet<(i32, i32)>,
    /// Columns whose old entity record the last `prepare_entity_save` could not read; they stay untouched.
    pub unreadable_entity_sections: usize,
    /// The compound of orbs, arrows, falling blocks, tridents, crystals and the dragon as loaded, found again by type and position.
    pub anon: HashMap<(String, [u64; 3]), (Vec3, Tag)>,
    /// UUIDs of the vehicles `restore_saved_vehicle` brought in from the player's file, so chunk copies spawn no second one.
    pub restored: HashSet<[i32; 4]>,
    /// Entities a native mod kept out of the level (`native_entity_join_level`), so `/summon` can fail as vanilla's refused add does.
    pub joins_canceled: u32,
    /// The inclusive `EntityId` watermark mods were told of joins through (`Announcement::Joins`).
    pub joined_through: u32,
    /// The entities mods were told of and that have not left since: id, type, and whether the last leave sweep saw it.
    pub live: Vec<(u32, String, bool)>,
    /// Entities a native mod removed (`entity_discard`): gone for every lookup from the call on, swept at the next departure sweep.
    pub removals: Vec<(Target, Option<sunrise_sim::store::key::EntityKey>)>,
    pub dragon_death_canceled: Option<HashSet<[i32; 4]>>,
    pub entity_metadata_on_disk: bool,
}

impl EntityMemory {
    /// Starts or refreshes scoreboard-cleanup tracking of entity `id` under `uuid`.
    pub fn track_scored(&mut self, id: u32, uuid: [i32; 4]) {
        match self.scored_entities.iter_mut().find(|(e, _)| *e == id) {
            Some(entry) => entry.1 = uuid,
            None => self.scored_entities.push((id, uuid)),
        }
    }

    /// Stops scoreboard-cleanup tracking of entity `id`.
    pub fn untrack_scored(&mut self, id: u32) {
        self.scored_entities.retain(|&(e, _)| e != id);
    }

    /// Restores the raw record a spawn overwrote, or removes the one it added (`journal_anon`).
    pub fn put_back_anon(&mut self, (key, was): ((String, [u64; 3]), Option<(Vec3, Tag)>)) {
        match was {
            Some(record) => self.anon.insert(key, record),
            None => self.anon.remove(&key),
        };
    }

    pub fn enter_mount_notification(&mut self, edge: (u32, u32, bool)) -> bool {
        if self.mount_notifications.contains(&edge) {
            return false;
        }
        self.mount_notifications.push(edge);
        true
    }

    pub fn leave_mount_notification(&mut self, edge: (u32, u32, bool)) {
        if let Some(pos) = self
            .mount_notifications
            .iter()
            .rposition(|&entry| entry == edge)
        {
            self.mount_notifications.remove(pos);
        }
    }

    #[inline]
    pub fn has_removals(&self) -> bool {
        !self.removals.is_empty()
    }

    pub fn push_removal(
        &mut self,
        target: Target,
        key: Option<sunrise_sim::store::key::EntityKey>,
    ) {
        for (entry, entry_key) in &mut self.removals {
            let same = match (key, *entry_key) {
                (Some(k), Some(ek)) => ek == k,
                _ => *entry == target,
            };
            if same {
                if entry_key.is_none() {
                    *entry_key = key;
                }
                return;
            }
        }
        self.removals.push((target, key));
    }

    pub fn contains_removal(&self, target: &Target) -> bool {
        self.removals.iter().any(|(entry, _)| entry == target)
    }

    #[inline]
    pub fn is_target_visible(
        &self,
        store: &sunrise_sim::store::entity_store::EntityStore<
            sunrise_sim::store::occupant::ServerOccupant,
        >,
        target: &Target,
    ) -> bool {
        crate::game::resident_memory::is_target_visible(store, self, target)
    }

    pub fn find_released_death(&self, id: u32) -> Option<&ReleasedDeath> {
        self.released_deaths
            .iter()
            .rev()
            .find(|entry| entry.id == id)
    }

    pub fn record_released_death(&mut self, record: ReleasedDeath) {
        if let Some(slot) = self
            .released_deaths
            .iter_mut()
            .find(|entry| entry.level == record.level && entry.key == record.key)
        {
            *slot = record;
        } else {
            self.released_deaths.push(record);
        }
    }

    pub fn consume_released_death_by_key(&mut self, key: sunrise_sim::store::key::EntityKey) {
        self.released_deaths.retain(|entry| entry.key != key);
    }

    pub fn consume_released_death_by_id(&mut self, id: u32) {
        self.released_deaths.retain(|entry| entry.id != id);
    }
}

impl crate::game::CommonGame<'_> {
    /// The compound an entity was loaded with (and commands have edited).
    pub fn persist_raw<'a>(&self, lp: &'a crate::game::CommonTurn, id: u32) -> Option<&'a Tag> {
        let key = mod_api::EntityId::new(id)
            .and_then(|eid| lp.lv.store.by_id(eid))
            .and_then(|occ| occ.entity_key())?;
        lp.lv.store.raw(key)
    }

    pub fn persist_raw_by_key<'a>(
        &self,
        lp: &'a crate::game::CommonTurn,
        key: sunrise_sim::store::key::EntityKey,
    ) -> Option<&'a Tag> {
        lp.lv.store.raw(key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::Dim;
    use crate::game::combat_common::PlayerCredit;
    use sunrise_sim::store::{key::EntityKey, level_lifetime::LevelInstance};

    #[test]
    fn mount_removals_and_released_deaths_preserve_order_and_identity() {
        let mut mem = EntityMemory::default();
        assert!(mem.enter_mount_notification((1, 2, true)));
        assert!(!mem.enter_mount_notification((1, 2, true)));
        assert!(mem.enter_mount_notification((3, 2, true)));
        mem.leave_mount_notification((3, 2, true));
        assert_eq!(mem.mount_notifications, vec![(1, 2, true)]);
        mem.leave_mount_notification((1, 2, true));
        assert!(mem.mount_notifications.is_empty());

        let k1 = EntityKey::from_parts(0, 1);
        let k2 = EntityKey::from_parts(0, 2);
        assert!(!mem.has_removals());
        mem.push_removal(Target::Mob(10), None);
        mem.push_removal(Target::Mob(10), Some(k1));
        assert_eq!(mem.removals, vec![(Target::Mob(10), Some(k1))]);
        assert!(mem.has_removals());
        assert!(mem.contains_removal(&Target::Mob(10)));

        let first = ReleasedDeath {
            level: LevelInstance::FIRST,
            key: k1,
            id: 10,
            died: true,
            credit: Some(PlayerCredit(7)),
            lead_killer: Some((9, Dim::Overworld)),
            love: Some(Some(2)),
        };
        mem.record_released_death(first.clone());
        let mut updated = first;
        updated.love = Some(None);
        mem.record_released_death(updated.clone());
        assert_eq!(mem.released_deaths.len(), 1);
        assert_eq!(mem.find_released_death(10), Some(&updated));
        let second = ReleasedDeath {
            level: LevelInstance::FIRST,
            key: k2,
            id: 11,
            died: true,
            credit: None,
            lead_killer: None,
            love: None,
        };
        mem.record_released_death(second);
        mem.consume_released_death_by_key(k1);
        assert!(mem.find_released_death(10).is_none());
        assert!(mem.find_released_death(11).is_some());
        mem.consume_released_death_by_id(11);
        assert!(mem.released_deaths.is_empty());
    }
}
