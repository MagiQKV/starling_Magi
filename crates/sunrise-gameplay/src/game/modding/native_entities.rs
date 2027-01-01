//! Entities for native server mods: `/summon`-style spawns through [`LevelRef::summon`] and the join and leave notices.
use super::commands::Target;
#[cfg(test)]
use super::commands::{data::summon_position_ok, place_summoned};
use crate::game::server_side::lan_entities::candidate_entity_id;
use mod_api::{EntityId, EntityRef, Incarnation, LevelRef, LevelWriteError};
use sunrise_core::geometry::Vec3;
use sunrise_core::nbt::Compound;
#[cfg(test)]
use sunrise_core::nbt::Tag;
use sunrise_gameplay_common::game::commands_common::target_id;
use sunrise_gameplay_common::game::native_entity_refs_common::{store_family, store_kind_id};
use sunrise_gameplay_common::game::native_hooks::entity_leave_level::GameHooks as _;
use sunrise_sim::store::base::RemovalReason;
use sunrise_sim::store::entity_store::RuntimeBits;
use sunrise_sim::store::family::Family;
use sunrise_sim::store::key::EntityKey;

/// The id of a summoned stack's root: its command target's, else `first` when an entity (`live`) holds it.
fn root_id(target: Option<Target>, first: u32, live: impl Fn(u32) -> bool) -> Option<u32> {
    match target {
        Some(t) => target_id(t),
        None => live(first).then_some(first),
    }
}

impl crate::game::ServerGame<'_> {
    /// Spawns `kind` at `pos` in the level `level` names from `nbt`, as `/summon` does: its [`EntityRef`], or `Ok(None)` when the summon refuses.
    pub fn level_summon(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        level: LevelRef,
        kind: &str,
        pos: [f64; 3],
        nbt: Compound,
    ) -> Result<Option<EntityRef>, LevelWriteError> {
        self.in_handle_level(
            lp,
            level,
            LevelWriteError::Unavailable,
            LevelWriteError::Stale,
            |game, lp| {
                let epoch = game
                    .common
                    .native_lifecycle
                    .epoch()
                    .ok_or(LevelWriteError::Unavailable)?;
                if game.entity_ids_exhausted() {
                    return Ok(None);
                }
                let chunk = ((pos[0].floor() as i32) >> 4, (pos[2].floor() as i32) >> 4);
                if !lp.common.lv.world.chunks.contains_key(&chunk) {
                    return Ok(None);
                }
                let first = candidate_entity_id(game.server.next_entity);
                let Ok(target) = game.summon_from_compound(lp, kind, pos, nbt) else {
                    return Ok(None);
                };
                // An id handed out to an entity a mod then kept out is not given back, so the root must be there.
                let id = root_id(target, first, |id| {
                    let store = &lp.common.lv.store;
                    EntityId::new(id)
                        .and_then(|id| store.by_id(id))
                        .and_then(|occupant| occupant.entity_key())
                        .and_then(|key| store.base(key))
                        .is_some_and(|base| !base.is_removed())
                });
                Ok(id
                    .and_then(EntityId::new)
                    .map(|id| EntityRef::new(epoch, id, Incarnation::ENTITY)))
            },
        )
    }
}

/// Entities joining and leaving the level (`native_entity_join_level`, `native_entity_leave_level`), for every kind in the store.
impl crate::game::ServerGame<'_> {
    /// Whether an entity may have joined since the last announcement; a join in another level may cost one harmless walk.
    fn joins_pending(&self, lp: &crate::game::server_side::ServerTurn) -> bool {
        self.server.next_entity > lp.common.lv.persist.joined_through
    }

    /// Tells `native_entity_join_level` once for every entity added since the last call, lowest id first; false when `watch` (an id, or 0) was kept out.
    pub fn native_joins_flush(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        loaded_from_disk: bool,
        watch: u32,
    ) -> bool {
        self.flush_joins(lp, loaded_from_disk, watch, &[], None)
    }

    /// `addFreshEntity` at a call site with a specific new entity, independent of an unrelated item `item_toss` still decides.
    pub(in crate::game) fn announce_fresh_join(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        id: u32,
    ) -> bool {
        if !self.common.is_logical_server() || mod_api::__private::mods().is_empty() {
            return true;
        }
        if self.common.hold_announcement(
            &mut lp.common,
            sunrise_gameplay_common::game::transactions::entities::Announcement::FreshJoin {
                key,
                id,
                pair: false,
            },
        ) {
            let Some((kind, _)) = self.key_kind_and_position(lp, key) else {
                return false;
            };
            self.construct_joining(lp, id, kind);
            return true;
        }
        self.admit_fresh_join(lp, key, id)
    }

    /// `addFreshEntity` of `key`, already in the store: its join, then LAN pairing once the join keeps it, at once or when a held join is told; false once refused.
    pub(in crate::game) fn add_fresh(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        id: u32,
    ) -> bool {
        if !self.announce_fresh_join(lp, key, id) || !self.join_held(lp, key, id) {
            return false;
        }
        self.lan_add_joined(lp, key);
        true
    }

    /// Leaves the add point of `key` to the tell of its join while a transaction or a telling commit holds joins: it marks the held fresh join, or holds one for an entity a flush batch was to tell; false when the add point runs now.
    pub(in crate::game) fn defer_add_to_join(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        id: u32,
    ) -> bool {
        if !self.common.is_logical_server()
            || mod_api::__private::mods().is_empty()
            || self.join_was_announced(lp, id)
        {
            return false;
        }
        if self.common.pair_when_told(&lp.common, id) {
            return true;
        }
        let joins = (lp.common.lv.store.base(key))
            .is_some_and(|base| base.id.get() == id && store_family(base.kind).is_some());
        joins
            && self.common.hold_announcement(
                &mut lp.common,
                sunrise_gameplay_common::game::transactions::entities::Announcement::FreshJoin {
                    key,
                    id,
                    pair: true,
                },
            )
    }

    /// Admits one fresh entity now, either synchronously or when its journal is told.
    pub(in crate::game) fn admit_fresh_join(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        id: u32,
    ) -> bool {
        if self.join_was_announced(lp, id) {
            return true;
        }
        if !self.join_held(lp, key, id) {
            return false;
        }
        self.common.native_lifecycle.admitting_joins.push(id);
        let kept = self.admit_join(lp, key, id, false);
        self.common.native_lifecycle.admitting_joins.pop();
        kept
    }

    /// [`Self::native_joins_flush`] that never announces the entities `removed` names and, with a `through`, none with a later id: a root commit's flush.
    pub(in crate::game::server_side) fn flush_joins(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        loaded_from_disk: bool,
        watch: u32,
        removed: &[u32],
        through: Option<u32>,
    ) -> bool {
        if !self.common.is_logical_server()
            || mod_api::__private::mods().is_empty()
            || !self.joins_pending(lp)
        {
            return true;
        }
        // Read before this call's own announcement is held: it reaches the entities to construct.
        let held_before = self.common.held_joins_through(&lp.common);
        let latest = self.server.next_entity;
        if through.is_none()
            && self.common.hold_announcement(
                &mut lp.common,
                sunrise_gameplay_common::game::transactions::entities::Announcement::Joins {
                    loaded_from_disk,
                    through: latest,
                },
            )
        {
            self.construct_held_join_batch(lp, held_before);
            return true;
        }
        let observed = through.map_or(latest, |through| through.min(latest));
        let mut kept = true;
        while let Some((key, id)) =
            self.next_unannounced(lp, lp.common.lv.persist.joined_through, removed, through)
        {
            lp.common.lv.persist.joined_through = id;
            if !self.admit_join(lp, key, id, loaded_from_disk) && id == watch {
                kept = false;
            }
        }
        // A held toss is not past yet: the mark stays before it.
        if self.common.native_lifecycle.held_joins.is_empty() {
            lp.common.lv.persist.joined_through = lp.common.lv.persist.joined_through.max(observed);
        }
        kept
    }

    /// Files the joins of a commit that unwound before it told them: membership only, no admission hook.
    pub(in crate::game::server_side) fn file_unwound_joins(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        removed: &[u32],
    ) {
        if !self.common.is_logical_server()
            || mod_api::__private::mods().is_empty()
            || !self.joins_pending(lp)
        {
            return;
        }
        let latest = self.server.next_entity;
        while let Some((key, id)) = self.next_unannounced(
            lp,
            lp.common.lv.persist.joined_through,
            removed,
            Some(latest),
        ) {
            lp.common.lv.persist.joined_through = id;
            if let Some((kind, at)) = self.key_kind_and_position(lp, key)
                && self.join_held(lp, key, id)
            {
                self.file_admitted_join(lp, id, kind, at);
            }
        }
        if self.common.native_lifecycle.held_joins.is_empty() {
            lp.common.lv.persist.joined_through = lp.common.lv.persist.joined_through.max(latest);
        }
    }

    #[inline(always)]
    fn construct_held_join_batch(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        held_before: u32,
    ) {
        // A held toss may have stopped construction before the prior batch ceiling.
        let mut mark = lp.common.lv.persist.joined_through;
        if self.common.native_lifecycle.held_joins.is_empty() {
            mark = mark.max(held_before);
        }
        while let Some((key, id)) = self.next_unannounced(lp, mark, &[], None) {
            mark = id;
            if let Some((kind, _)) = self.key_kind_and_position(lp, key) {
                self.construct_joining(lp, id, kind);
            }
        }
    }

    /// `PersistentEntitySectionManager.addEntity` for a fresh or waiting entity; NeoForge asks `EntityJoinLevelEvent` before filing it in its section.
    fn admit_join(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        id: u32,
        loaded_from_disk: bool,
    ) -> bool {
        let (kind, at) = self
            .key_kind_and_position(lp, key)
            .expect("a joining entity is in the store");
        let entity_id = EntityId::new(id).expect("non-zero entity id");
        let mut canceled = false;
        let dimension = lp.common.lv.dim().id();
        #[cfg(any(test, feature = "state-digest"))]
        self.common.native_lifecycle.membership_admissions.push(id);
        let admission = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.construct_joining(lp, id, kind);
            // No lifecycle epoch means no mod is loaded to hear it.
            if let Some(epoch) = self.common.native_lifecycle.epoch() {
                self.native_entity_join_level(
                    lp,
                    dimension,
                    kind,
                    [at.x, at.y, at.z],
                    loaded_from_disk,
                    EntityRef::new(epoch, entity_id, Incarnation::ENTITY),
                    &mut canceled,
                );
            }
            #[cfg(any(test, feature = "test-support"))]
            {
                use super::pending_births::escaping_fault::{self, At};
                escaping_fault::reach(At::Admission, id);
            }
        }));
        #[cfg(any(test, feature = "state-digest"))]
        self.common.native_lifecycle.membership_admissions.pop();
        let spawn = self
            .common
            .native_lifecycle
            .pending_item_spawns
            .iter()
            .position(|entry| entry.0 == id)
            .map(|index| {
                self.common
                    .native_lifecycle
                    .pending_item_spawns
                    .remove(index)
            });
        if canceled || admission.is_err() {
            self.retire_refused_join(lp, key, id, &admission);
            if let Err(payload) = admission {
                std::panic::resume_unwind(payload);
            }
            lp.common.lv.persist.joins_canceled += 1;
            return false;
        }
        // A teleported candidate already went through admission in its destination.
        if self.join_held(lp, key, id) {
            self.file_admitted_join(lp, id, kind, at);
            if let Some((id, item, count, position)) = spawn {
                self.native_item_spawn(lp, id, &item, count, position);
            }
        }
        true
    }

    #[inline(always)]
    fn file_admitted_join(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        kind: &str,
        at: Vec3,
    ) {
        self.remember_join(lp, id, kind);
        self.entity_section_joined(lp, id, [at.x, at.y, at.z]);
    }

    /// `Entity.<init>` comes before `addFreshEntity`: an entity that started on a path that doesn't tell it is told here.
    fn construct_joining(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        kind: &str,
    ) {
        self.initialize_entity(lp, mod_api::Holder::Entity(id), kind);
        // Constructor writes were canonical but unbound before insertion; the real lifetime is resident before join listeners query it.
        if self
            .common
            .entity_attachments
            .get(&id)
            .is_some_and(|map| map.has_index_entries())
            && let Err(error) = self.bind_resident_entity_attachments(lp, id)
        {
            log::warn!("constructor attachment binding failed for entity {id}: {error:?}");
        }
    }

    /// The live entity with the lowest id past `mark` (and, with a `through`, none past it) that is not `skipped`, announced or being admitted.
    fn next_unannounced(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        mark: u32,
        skipped: &[u32],
        through: Option<u32>,
    ) -> Option<(EntityKey, u32)> {
        let lv = &lp.common.lv;
        let mut best: Option<(EntityKey, u32)> = None;
        for (key, base) in lv.store.iter_live_bases() {
            let id = base.id.get();
            if id <= mark
                || through.is_some_and(|through| id > through)
                || best.is_some_and(|(_, lowest)| id >= lowest)
                || skipped.contains(&id)
                || lv.store.life(key).is_some_and(|bits| {
                    bits & (RuntimeBits::REMOVAL_PENDING | RuntimeBits::DESTROYING) != 0
                })
                || lv
                    .persist
                    .removals
                    .iter()
                    .any(|&(target, _)| target_id(target) == Some(id))
                || lv
                    .persist
                    .destroying_vehicle_stack
                    .iter()
                    .any(|target| target_id(*target) == Some(id))
                || self.common.native_lifecycle.admitting_joins.contains(&id)
                || self.join_was_announced(lp, id)
                || store_family(base.kind).is_none()
            {
                continue;
            }
            best = Some((key, id));
        }
        // A toss still being asked (`item_toss`) ends the flush: it and what joined after wait.
        best.filter(|&(_, id)| !self.common.native_lifecycle.held_joins.contains(&id))
    }

    pub(in crate::game) fn join_was_announced(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        id: u32,
    ) -> bool {
        lp.common
            .lv
            .persist
            .live
            .binary_search_by_key(&id, |entry| entry.0)
            .is_ok()
    }

    fn remember_join(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        kind: &str,
    ) {
        let index = lp
            .common
            .lv
            .persist
            .live
            .binary_search_by_key(&id, |entry| entry.0)
            .unwrap_or_else(|i| i);
        lp.common
            .lv
            .persist
            .live
            .insert(index, (id, kind.to_owned(), true));
    }

    /// The type id and position a mod is told of; None when `key` no longer holds a live entity.
    fn key_kind_and_position(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) -> Option<(&'static str, Vec3)> {
        let base = lp.common.lv.store.base(key)?;
        Some((store_kind_id(base.kind)?, base.position()))
    }

    /// Whether `key` still holds the live entity `id`: a listener may have removed it.
    pub(in crate::game) fn join_held(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        key: EntityKey,
        id: u32,
    ) -> bool {
        lp.common
            .lv
            .store
            .base(key)
            .is_some_and(|base| base.id.get() == id && !base.is_removed())
    }

    #[inline(always)]
    fn retire_refused_join(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        id: u32,
        admission: &std::thread::Result<()>,
    ) {
        // A listener may have removed the entity already.
        if self.join_held(lp, key, id) {
            let retained = admission.is_ok()
                && EntityId::new(id)
                    .is_some_and(|entity_id| self.detach_natural_candidate(lp, entity_id, key));
            if !retained {
                self.discard_joined(lp, key);
            }
        }
        self.forget_entity(lp, id);
    }

    /// Takes the entity out of the level, before it ever ticked.
    fn discard_joined(&mut self, lp: &mut crate::game::server_side::ServerTurn, key: EntityKey) {
        let Some(family) = lp
            .common
            .lv
            .store
            .base(key)
            .and_then(|base| store_family(base.kind))
        else {
            return;
        };
        let parts: Vec<u32> = if family == Family::Dragon {
            lp.common
                .lv
                .store
                .parts_of(key)
                .map(|part| part.part_id.get())
                .collect()
        } else {
            Vec::new()
        };
        self.ensure_host_store_scope(lp);
        let Ok(pin) = self
            .server
            .levels
            .0
            .pin_lifetime(lp.common.lv.store.lifetime())
        else {
            return;
        };
        let mut edit = lp
            .common
            .lv
            .store
            .edit_server(self.server.levels.0.directory_mut(), pin);
        edit.remove(key, RemovalReason::Discarded);
        edit.commit();
        lp.common.lv.bodies.remove(family, key);
        for part in parts {
            self.forget_entity(lp, part);
        }
    }

    /// Entities that were moved, not added (a portal's arrival keeps being silent): everything now in the level counts as announced, and will be told when it leaves.
    pub fn native_joins_skip(&mut self, lp: &mut crate::game::server_side::ServerTurn) {
        let observed = self.server.next_entity;
        if self.common.is_logical_server() && !mod_api::__private::mods().is_empty() {
            while let Some((key, id)) =
                self.next_unannounced(lp, lp.common.lv.persist.joined_through, &[], None)
            {
                lp.common.lv.persist.joined_through = id;
                if let Some((kind, _)) = self.key_kind_and_position(lp, key) {
                    self.remember_join(lp, id, kind);
                }
            }
        }
        lp.common.lv.persist.joined_through = lp.common.lv.persist.joined_through.max(observed);
    }

    /// An entity taken out of the level without leaving it (an item through an End gateway): forgotten, not told of.
    #[allow(dead_code)]
    pub(in crate::game::server_side) fn native_leave_skip(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
    ) {
        self.entity_section_forget(lp, id);
        if let Ok(i) = lp.common.lv.persist.live.binary_search_by_key(&id, |l| l.0) {
            lp.common.lv.persist.live.remove(i);
        }
    }

    /// Entity `id` has left the level: told once, if mods were told it joined.
    pub fn native_entity_left(&mut self, lp: &mut crate::game::server_side::ServerTurn, id: u32) {
        if self.common.hold_announcement(
            &mut lp.common,
            sunrise_gameplay_common::game::transactions::entities::Announcement::Left(id),
        ) {
            return;
        }
        self.entity_left_now(lp, id);
    }

    /// [`Self::native_entity_left`] told now, though a transaction or a commit holds the rest: the root commit's own telling.
    pub(in crate::game::server_side) fn entity_left_now(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
    ) {
        self.entity_section_forget(lp, id);
        if let Ok(i) = lp.common.lv.persist.live.binary_search_by_key(&id, |l| l.0) {
            let (id, kind, _) = lp.common.lv.persist.live.remove(i);
            let dimension = lp.common.lv.dim().id();
            self.native_entity_leave_level(lp, dimension, id, &kind);
        }
    }

    /// Tells `native_entity_leave_level` for every announced entity no longer in the store, lowest id first; nothing runs when no mod is loaded or none was announced.
    pub fn native_leaves_flush(&mut self, lp: &mut crate::game::server_side::ServerTurn) {
        self.native_removals_flush(lp);
        if lp.common.lv.persist.live.is_empty()
            || self.common.hold_announcement(
                &mut lp.common,
                sunrise_gameplay_common::game::transactions::entities::Announcement::Leaves,
            )
        {
            return;
        }
        self.leaves_now(lp);
    }

    /// [`Self::native_leaves_flush`] past its guards and told now, though a transaction or a commit holds the rest: the root commit's own telling.
    pub(in crate::game::server_side) fn leaves_now(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) {
        let lv = &mut lp.common.lv;
        for l in &mut lv.persist.live {
            l.2 = false;
        }
        for (_, base) in lv.store.iter_live_bases() {
            if let Ok(i) = lv
                .persist
                .live
                .binary_search_by_key(&base.id.get(), |l| l.0)
            {
                lv.persist.live[i].2 = true;
            }
        }
        while let Some(i) = lp.common.lv.persist.live.iter().position(|l| !l.2) {
            let (id, kind, _) = lp.common.lv.persist.live.remove(i);
            self.entity_section_forget(lp, id);
            let dimension = lp.common.lv.dim().id();
            self.native_entity_leave_level(lp, dimension, id, &kind);
        }
    }
}

use sunrise_gameplay_common::game::entity_initialization_common::EntityInitializationCommonGameExt1 as _;

use sunrise_gameplay_common::game::entity_sections::EntitySectionsGameExt1 as _;

#[cfg(test)]
mod tests {
    use super::*;
    use sunrise_gameplay_common::game::SideGame as _;
    use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
    use sunrise_gameplay_common::game::transactions::TransactionsGameExt as _;

    #[test]
    fn a_passenger_without_a_position_stands_where_the_stack_is_summoned() {
        let mut rider = Compound::new();
        rider.insert("id".into(), Tag::String("minecraft:pig".into()));
        let mut root = Compound::new();
        root.insert("id".into(), Tag::String("minecraft:pig".into()));
        root.insert("Passengers".into(), Tag::List(vec![Tag::Compound(rider)]));
        let mut tag = Tag::Compound(root);
        place_summoned(&mut tag, [1.5, 70.0, -2.5]);
        let pos = Tag::List(
            [1.5, 70.0, -2.5]
                .map(|v: f64| Tag::Double(v.to_bits()))
                .to_vec(),
        );
        let Tag::Compound(root) = &tag else { panic!() };
        assert_eq!(root.get_str("Pos"), Some(&pos));
        let Some(Tag::List(riders)) = root.get_str("Passengers") else {
            panic!("no passengers");
        };
        let Tag::Compound(rider) = &riders[0] else {
            panic!()
        };
        assert_eq!(rider.get_str("Pos"), Some(&pos));
    }

    #[test]
    fn an_orb_root_has_an_id_only_while_it_is_in_the_level() {
        // Spawned: the orb holds the first id.
        assert_eq!(root_id(None, 36, |id| id == 36), Some(36));
        // A mod kept it out: id 36 was handed out, but no entity holds it.
        assert_eq!(root_id(None, 36, |_| false), None);
        // A command target answers for itself.
        assert_eq!(root_id(Some(Target::Mob(40)), 36, |_| false), Some(40));
        assert_eq!(root_id(Some(Target::Player), 36, |_| true), None);
    }

    #[test]
    fn summon_positions_are_summons() {
        assert!(summon_position_ok([0.5, 64.0, 0.5]));
        assert!(summon_position_ok([-3.0e7, 64.0, 0.5]));
        assert!(!summon_position_ok([3.0e7, 64.0, 0.5]));
        assert!(!summon_position_ok([0.5, f64::NAN, 0.5]));
    }

    #[test]
    #[ignore = "daily"]
    fn receiver_summon_refuses_a_tree_with_a_resident_passenger_uuid() {
        use sunrise_core::nbt::parse_snbt;
        use sunrise_level::chunk::Chunk;

        crate::game::native_entity_refs::tests::with_game(|game| {
            game.with_turn(|game, lp| {
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((0, 0), std::sync::Arc::new(Chunk::empty(0, 0)));
                let level = game.level(lp, lp.common.lv.dim().id()).unwrap();
                let compound = |s| match parse_snbt(s).unwrap().0 {
                    Tag::Compound(c) => c,
                    _ => panic!("expected a compound"),
                };
                let existing = level
                    .summon(
                        &mut game.at(lp),
                        "minecraft:pig",
                        [1.5, 70.0, 1.5],
                        compound("{UUID:[I;22,33,44,55]}"),
                    )
                    .unwrap()
                    .unwrap();
                let next = game.server.next_entity;
                let tree = compound(
                    r#"{UUID:[I;11,22,33,44],Passengers:[{id:"minecraft:pig",UUID:[I;22,33,44,55]}]}"#,
                );
                assert_eq!(
                    level.summon(&mut game.at(lp), "minecraft:pig", [2.5, 70.0, 1.5], tree),
                    Ok(None)
                );
                let lv = &lp.common.lv;
                assert_eq!(
                    lv.bodies
                        .mobs
                        .iter()
                        .filter_map(|(key, _)| lv.store.base(key))
                        .map(|base| base.id)
                        .collect::<Vec<_>>(),
                    [existing.id()]
                );
                assert_eq!(
                    game.server.next_entity, next,
                    "not even the root entered construction"
                );
            })
        });
    }

    #[test]
    #[ignore = "daily"]
    fn summon_into_parked_level_uses_level_handle_and_refuses_in_transaction() {
        use sunrise_gameplay_common::game::Dim;
        use sunrise_level::chunk::Chunk;

        crate::game::native_entity_refs::tests::with_game(|game| {
            game.with_turn(|game, lp| {
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((0, 0), std::sync::Arc::new(Chunk::empty(0, 0)));
                let overworld = game.level(lp, "minecraft:overworld").unwrap();
                let nether = Dim::Nether;
                (lp.common.lv.dim() != nether && !game.common.options.execution_role.is_client())
                    .then_some(lp.common.lv.dim())
                    .filter(|_| game.set_root_dim(lp, nether).is_ok())
                    .expect("entered nether");
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((0, 0), std::sync::Arc::new(Chunk::empty(0, 0)));

                game.storage_scope(lp, |game, lp, _| {
                    assert!(
                        overworld
                            .summon(
                                &mut game.at(lp),
                                "minecraft:pig",
                                [1.5, 70.0, 1.5],
                                Compound::new()
                            )
                            .unwrap()
                            .is_some()
                    );
                    ((), false)
                });

                let pig = overworld
                    .summon(
                        &mut game.at(lp),
                        "minecraft:pig",
                        [1.5, 70.0, 1.5],
                        Compound::new(),
                    )
                    .unwrap()
                    .expect("summoned in parked overworld");
                assert_eq!(lp.common.lv.dim(), nether);
                assert!(lp.common.lv.bodies.mobs.iter().next().is_none());
                let parked = game
                    .server
                    .levels
                    .0
                    .home(Dim::Overworld)
                    .map(|l| &l.common)
                    .unwrap();
                assert!(parked.bodies.mobs.iter().any(|(key, _)| {
                    parked
                        .store
                        .base(key)
                        .is_some_and(|base| base.id == pig.id())
                }));

                let stale_epoch = mod_api::WorldEpoch::new(
                    game.common
                        .native_lifecycle
                        .epoch()
                        .unwrap()
                        .get()
                        .wrapping_add(1),
                );
                let stale = LevelRef::new(stale_epoch, mod_api::DimensionKey::OVERWORLD);
                assert_eq!(
                    stale.summon(
                        &mut game.at(lp),
                        "minecraft:pig",
                        [1.5, 70.0, 1.5],
                        Compound::new()
                    ),
                    Err(LevelWriteError::Stale)
                );

                (lp.common.lv.dim() != Dim::Overworld
                    && !game.common.options.execution_role.is_client())
                .then_some(lp.common.lv.dim())
                .filter(|_| game.set_root_dim(lp, Dim::Overworld).is_ok())
                .expect("entered Overworld");
                assert_eq!(game.entity(lp, pig.id().get()), Some(pig));
            })
        });
    }
}

#[cfg(test)]
mod departure_order_tests {
    use super::*;
    use crate::game::{
        native_entity_refs::tests::with_resident_game, natural_spawning::NaturalAdmission,
    };
    use mod_api::__private::entity_types;
    use sunrise_sim::mobs::Mob;
    use sunrise_sim::store::base::{DEFAULT_MAX_AIR, EntityBase};
    use sunrise_sim::store::cold::ColdBase;

    #[test]
    #[ignore = "daily"]
    fn refused_join_detaches_a_vetoed_candidate_before_forgetting_and_drops_a_panicking_one() {
        with_resident_game(|game| {
            game.with_turn(|game, lp| {
                let kind = game.res.mob_types().get("minecraft:pig").unwrap().clone();
                for admission in [
                    Ok(()),
                    Err(Box::new("join panicked") as Box<dyn std::any::Any + Send>),
                ] {
                    let id = game.take_entity_id();
                    let entity_id = EntityId::new(id).unwrap();
                    let base = EntityBase::new(
                        entity_id,
                        entity_types::PIG,
                        [0, 0, 0, id as i32],
                        Vec3::ZERO,
                        DEFAULT_MAX_AIR,
                    );
                    let key =
                        game.admit_new_mob(lp, base, ColdBase::new(), Mob::new(kind.clone(), 0.0));
                    game.server.natural_admission = Some(NaturalAdmission::Placed {
                        level: lp.common.lv.dim(),
                        id: entity_id,
                        key,
                    });
                    game.edit_server(lp).replace_raw(
                        key,
                        Some(Tag::compound([(
                            "Tags",
                            Tag::List(vec![Tag::String("candidate".into())]),
                        )])),
                    );

                    game.retire_refused_join(lp, key, id, &admission);

                    match &game.server.natural_admission {
                        Some(NaturalAdmission::Detached(candidate)) if admission.is_ok() => {
                            assert_eq!(candidate.mob().extra.spawn_tags, ["candidate"]);
                        }
                        Some(NaturalAdmission::Placed { id: candidate, .. })
                            if admission.is_err() =>
                        {
                            assert_eq!(*candidate, entity_id);
                        }
                        _ => panic!("wrong natural candidate ownership after refusal"),
                    }
                    assert!(lp.common.lv.bodies.mobs.iter().next().is_none());
                    assert!(game.common.persist_raw(&lp.common, id).is_none());
                }
            })
        });
    }
}

#[cfg(test)]
mod mod_mob_join_tests {
    use super::*;
    use crate::game::native_entity_refs::tests::{
        prepare_entity_ticking_neighborhood, ruby_types_root, run_fresh_cases, with_game_at,
    };
    use sunrise_gameplay_common::game::SideGame as _;
    use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;

    const CASE: &str = "SUNRISE_MOD_MOB_JOIN_CASE";
    const HOUND: &str = "ruby:hound";

    /// A mod mob declared by a template has no vanilla table row; summoning it joins it under its own type id.
    #[test]
    #[ignore = "daily"]
    fn a_template_declared_mod_mob_summons_and_joins() {
        if run_fresh_cases(
            concat!(
                module_path!(),
                "::a_template_declared_mod_mob_summons_and_joins"
            )
            .split_once("::")
            .unwrap()
            .1,
            CASE,
            &["hound"],
        ) {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let root = ruby_types_root(
            dir.path(),
            &[("hound", r#"{"template":"minecraft:villager"}"#)],
        );
        with_game_at(root, |game| {
            game.with_turn(|game, lp| {
                prepare_entity_ticking_neighborhood(
                    game,
                    lp,
                    sunrise_core::position::ChunkPos::new(0, 0),
                );
                let level = game.level(lp, lp.common.lv.dim().id()).unwrap();
                let hound = level
                    .summon(&mut game.at(lp), HOUND, [1.5, 70.0, 1.5], Compound::new())
                    .unwrap()
                    .expect("the hound joins the level");
                let kind = mod_api::__private::resolved_entity_type_key(HOUND).unwrap();
                let (key, _) = lp
                    .common
                    .lv
                    .bodies
                    .mobs
                    .iter()
                    .find(|&(key, _)| {
                        lp.common
                            .lv
                            .store
                            .base(key)
                            .is_some_and(|base| base.id == hound.id())
                    })
                    .expect("the hound is a resident mob");
                assert_eq!(lp.common.lv.store.base(key).unwrap().kind, kind);
                assert_eq!(
                    game.key_kind_and_position(lp, key).map(|(id, _)| id),
                    Some(HOUND)
                );
            })
        });
    }
}
