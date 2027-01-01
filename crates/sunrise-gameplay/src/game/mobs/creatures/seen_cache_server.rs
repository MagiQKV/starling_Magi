use super::borrowed_tick::{mob_read, mob_synced_ref};
use crate::game::server_side::ServerTurn;
use sunrise_gameplay_common::game::tables::GameItems as _;
use sunrise_level::fast_hash::FxHashMap;
use sunrise_sim::mobs::{Seen, Species, seen_grid::SeenGrid};
use sunrise_sim::store::entity_store::EntityStore;
use sunrise_sim::store::key::EntityKey;
use sunrise_sim::store::occupant::ServerOccupant;
use sunrise_sim::turn_changes::RevisionStamp;

/// Stamps `row` with the section seat the store files mob `key` under.
fn stamp_section(store: &EntityStore<ServerOccupant>, key: EntityKey, row: &mut Seen) {
    if let Some(seat) = store.section_of(ServerOccupant::Entity(key)) {
        row.section = seat;
    }
}

#[cfg(test)]
thread_local! {
    static SEEN_CACHE_REBUILDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
fn seen_rebuild_count() -> usize {
    SEEN_CACHE_REBUILDS.with(std::cell::Cell::get)
}

/// The others' view one level's mobs read during its walk: aligned keys and the row mirror `MobWorld` borrows.
#[derive(Default)]
pub(in crate::game) struct SeenCache {
    keys: Vec<EntityKey>,
    rows: Vec<Seen>,
    index: FxHashMap<u32, u32>, // LOOKUP
    villagers: Vec<u32>,
    solids: Vec<u32>,
    grid: SeenGrid,
    epoch: Option<RevisionStamp>,
    refreshed_pass: Option<u64>,
}

impl SeenCache {
    pub(in crate::game) fn rows(&self) -> &[Seen] {
        &self.rows
    }

    pub(in crate::game) fn grid(&self) -> &SeenGrid {
        &self.grid
    }

    pub(in crate::game) fn index(&self) -> &FxHashMap<u32, u32> {
        &self.index
    }

    pub(in crate::game) fn villagers(&self) -> &[u32] {
        &self.villagers
    }

    pub(in crate::game) fn solids(&self) -> &[u32] {
        &self.solids
    }

    pub(in crate::game) fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// The slot holding mob `key` with id `id`, when the view has it there.
    fn slot_of(&self, key: EntityKey, id: u32) -> Option<usize> {
        let slot = *self.index.get(&id)? as usize;
        (self.keys.get(slot) == Some(&key)).then_some(slot)
    }

    /// Rewrites row `slot` through `write`, keeping the grid and slot lists in step; false when the row's mob id changed.
    fn write_row(&mut self, slot: usize, write: impl FnOnce(&mut Seen)) -> bool {
        let row = &mut self.rows[slot];
        let (id, bounds) = (row.id, row.bounds);
        write(row);
        let (now_id, now_bounds, villager, solid) = (
            row.id,
            row.bounds,
            row.species == Species::Villager,
            row.may_block_mobs(),
        );
        if now_id != id {
            return false;
        }
        if now_bounds != bounds {
            self.grid.update(slot, now_bounds);
        }
        set_member(&mut self.villagers, slot as u32, villager);
        set_member(&mut self.solids, slot as u32, solid);
        true
    }

    /// Marks row `slot` as a removed mob's until the next rebuild drops it.
    fn mark_row_removed(&mut self, slot: usize) {
        if let Some(row) = self.rows.get_mut(slot) {
            row.alive = false;
            row.removed = true;
        }
    }

    /// Appends mob `key`'s row as the last one.
    fn push_row(&mut self, key: EntityKey, row: Seen) {
        let slot = self.rows.len() as u32;
        self.index.entry(row.id).or_insert(slot);
        if row.may_block_mobs() {
            self.solids.push(slot);
        }
        if row.species == Species::Villager {
            self.villagers.push(slot);
        }
        self.grid.push(row.bounds);
        self.keys.push(key);
        self.rows.push(row);
    }

    /// Takes row `slot` out: the last row moves into its slot.
    fn remove_row(&mut self, slot: usize) {
        let last = self.rows.len() - 1;
        self.rows.swap_remove(slot);
        self.keys.swap_remove(slot);
        swap_remove_slot(&mut self.villagers, slot as u32, last as u32);
        swap_remove_slot(&mut self.solids, slot as u32, last as u32);
        if let Some(moved) = self.rows.get(slot) {
            if let Some(at) = self.index.get_mut(&moved.id)
                && *at == last as u32
            {
                *at = slot as u32;
            }
            self.grid.update(slot, moved.bounds);
        }
        self.grid.remove_and_shift(last);
    }
}

/// Puts `slot` in or out of an ascending slot list.
fn set_member(list: &mut Vec<u32>, slot: u32, member: bool) {
    match (list.binary_search(&slot), member) {
        (Err(at), true) => list.insert(at, slot),
        (Ok(at), false) => {
            list.remove(at);
        }
        _ => {}
    }
}

/// Mirrors a `swap_remove` of row `slot` (with `last` the final row) in an ascending slot list.
fn swap_remove_slot(slots: &mut Vec<u32>, slot: u32, last: u32) {
    if let Ok(at) = slots.binary_search(&slot) {
        slots.remove(at);
    }
    if slot != last
        && let Ok(at) = slots.binary_search(&last)
    {
        slots.remove(at);
        let to = slots.binary_search(&slot).unwrap_or_else(|to| to);
        slots.insert(to, slot);
    }
}

impl crate::game::ServerGame<'_> {
    /// Rebuilds the level's others' view from its resident mobs, reusing the cache's buffers.
    pub(in crate::game) fn rebuild_seen_cache(&mut self, lp: &mut ServerTurn) {
        #[cfg(test)]
        SEEN_CACHE_REBUILDS.with(|count| count.set(count.get() + 1));
        let mut cache = std::mem::take(&mut lp.lv.seen);
        let mut keys = std::mem::take(&mut cache.keys);
        keys.clear();
        {
            let lv = &lp.common.lv;
            let items = self.items();
            let rides = self.mob_rides(lp);
            let mut count = 0;
            for (key, m) in lv.bodies.mobs.iter() {
                let (Some(base), Some(synced)) =
                    (lv.store.base(key), mob_synced_ref(&lv.store, key))
                else {
                    continue;
                };
                let rides = rides.with_known_key(base.id.get(), lv.store.instance(), key);
                match cache.rows.get_mut(count) {
                    Some(row) => {
                        m.seen_into(row, base, synced, &rides, items);
                        stamp_section(&lv.store, key, row);
                    }
                    None => {
                        let mut row = m.seen(base, synced, &rides, None, items);
                        stamp_section(&lv.store, key, &mut row);
                        cache.rows.push(row);
                    }
                }
                keys.push(key);
                count += 1;
            }
            cache.rows.truncate(count);
        }
        cache.keys = keys;
        cache.index.clear();
        cache.villagers.clear();
        cache.solids.clear();
        for (slot, row) in cache.rows.iter().enumerate() {
            cache.index.entry(row.id).or_insert(slot as u32);
            if row.may_block_mobs() {
                cache.solids.push(slot as u32);
            }
            if row.species == Species::Villager {
                cache.villagers.push(slot as u32);
            }
        }
        cache.grid.rebuild(cache.rows.iter().map(|row| row.bounds));
        let mobs = &lp.common.lv.bodies.mobs;
        cache.epoch = (cache.rows.len() == mobs.len()).then(|| mobs.order_epoch());
        cache.refreshed_pass = Some(self.server.ordered.round.pass);
        lp.lv.seen = cache;
    }

    /// Marks the level's rows as a previous walk's, to be refreshed before a turn reads them.
    pub(in crate::game) fn mark_seen_walk_stale(&mut self, lp: &mut ServerTurn) {
        lp.lv.seen.refreshed_pass = None;
    }

    /// Brings the others' view up to the resident rows without rebuilding it: re-reads every row when `refresh`, then appends the rows spawned since; false when it cannot lead them.
    fn sync_seen_rows(&mut self, lp: &mut ServerTurn, refresh: bool) -> bool {
        let held = lp.lv.seen.rows.len();
        {
            let mobs = &lp.common.lv.bodies.mobs;
            let cache = &lp.lv.seen;
            if cache.epoch != Some(mobs.order_epoch())
                || cache.keys.len() != held
                || held > mobs.len()
            {
                return false;
            }
        }
        let mut cache = std::mem::take(&mut lp.lv.seen);
        let mut synced = true;
        {
            let lv = &lp.common.lv;
            let items = self.items();
            let rides = self.mob_rides(lp);
            let from = if refresh { 0 } else { held };
            for (slot, (key, m)) in lv.bodies.mobs.iter().enumerate().skip(from) {
                let (Some(base), Some(read)) = (lv.store.base(key), mob_synced_ref(&lv.store, key))
                else {
                    synced = false;
                    break;
                };
                let rides = rides.with_known_key(base.id.get(), lv.store.instance(), key);
                if slot < held {
                    let written = cache.write_row(slot, |row| {
                        m.seen_into(row, base, read, &rides, items);
                        stamp_section(&lv.store, key, row);
                    });
                    if !written {
                        synced = false;
                        break;
                    }
                } else {
                    let mut row = m.seen(base, read, &rides, None, items);
                    stamp_section(&lv.store, key, &mut row);
                    cache.push_row(key, row);
                }
            }
        }
        if !synced {
            cache.epoch = None;
        } else if refresh {
            cache.refreshed_pass = Some(self.server.ordered.round.pass);
        }
        lp.lv.seen = cache;
        synced
    }

    /// Brings the others' view up to the residents in place, rebuilding it when its rows no longer lead them.
    pub(in crate::game) fn refresh_or_rebuild_seen_cache(&mut self, lp: &mut ServerTurn) {
        if !self.sync_seen_rows(lp, true) {
            self.rebuild_seen_cache(lp);
        }
    }

    /// Brings the others' view up to the residents unless it is current and holds mob `id`.
    pub(in crate::game) fn ensure_seen_cache(&mut self, lp: &mut ServerTurn, id: u32) {
        let pass = self.server.ordered.round.pass;
        let needs_refresh = lp.lv.seen.refreshed_pass != Some(pass);
        let (epoch_ok, current) = {
            let cache = &lp.lv.seen;
            let mobs = &lp.common.lv.bodies.mobs;
            let epoch_ok = cache.epoch == Some(mobs.order_epoch());
            let current = !needs_refresh && epoch_ok && cache.rows.len() == mobs.len();
            (epoch_ok, current)
        };
        if !(current && lp.lv.seen.index.contains_key(&id))
            && (!epoch_ok
                || !self.sync_seen_rows(lp, needs_refresh)
                || !lp.lv.seen.index.contains_key(&id))
        {
            self.rebuild_seen_cache(lp);
        }
        debug_assert_eq!(lp.lv.seen.keys.len(), lp.lv.seen.rows.len());
    }

    /// Takes mob `id`'s row out of the others' view after its resident row left the mobs; `before` is the mobs' `(order_epoch, len)` from just before.
    pub(in crate::game) fn mark_seen_removed(
        &mut self,
        lp: &mut ServerTurn,
        id: u32,
        before: (RevisionStamp, usize),
    ) {
        let (epoch_before, len_before) = before;
        let cache = &mut lp.lv.seen;
        if cache.epoch != Some(epoch_before) || cache.rows.len() != len_before {
            if let Some(&slot) = cache.index.get(&id) {
                cache.mark_row_removed(slot as usize);
            }
            cache.epoch = None;
            return;
        }
        let Some(slot) = cache.index.remove(&id) else {
            cache.epoch = None;
            return;
        };
        if slot as usize >= cache.rows.len() || cache.keys.len() != cache.rows.len() {
            cache.mark_row_removed(slot as usize);
            cache.epoch = None;
            return;
        }
        cache.remove_row(slot as usize);
        let mobs = &lp.common.lv.bodies.mobs;
        cache.epoch = (cache.rows.len() == mobs.len()).then(|| mobs.order_epoch());
    }

    /// Re-reads mob `key`'s row of the others' view; a mob that left (`!kept`, or no longer resident) leaves the view.
    pub(in crate::game) fn refresh_seen_slot(
        &mut self,
        lp: &mut ServerTurn,
        key: EntityKey,
        id: u32,
        kept: bool,
    ) {
        let mobs = &lp.common.lv.bodies.mobs;
        let live = lp.lv.seen.epoch == Some(mobs.order_epoch());
        if !kept {
            let cache = &mut lp.lv.seen;
            if !live || cache.rows.len() != mobs.len() || cache.index.contains_key(&id) {
                if let Some(&slot) = cache.index.get(&id) {
                    cache.mark_row_removed(slot as usize);
                }
                cache.epoch = None;
            }
            return;
        }
        if !live {
            return;
        }
        let Some(slot) = lp.lv.seen.slot_of(key, id) else {
            return;
        };
        let mut cache = std::mem::take(&mut lp.lv.seen);
        let written = {
            let lv = &lp.common.lv;
            let items = self.items();
            let rides = self.mob_rides(lp);
            mob_read(&lv.bodies.mobs, &lv.store, key).is_some_and(|read| {
                let rides = rides.with_known_key(read.base.id.get(), lv.store.instance(), key);
                cache.write_row(slot, |row| {
                    read.mob
                        .seen_into(row, read.base, read.synced, &rides, items);
                    stamp_section(&lv.store, key, row);
                })
            })
        };
        if !written {
            cache.epoch = None;
        }
        lp.lv.seen = cache;
    }

    /// Panics unless the level's cache, its keys and its row mirror equal what a rebuild from its resident mobs would hold.
    #[cfg(any(test, feature = "test-support"))]
    #[cfg_attr(not(test), allow(dead_code))]
    pub(in crate::game) fn assert_seen_matches_rebuild(&self, lp: &ServerTurn) {
        let lv = &lp.common.lv;
        let items = self.items();
        let rides = self.mob_rides(lp);
        let mut rows = Vec::new();
        let mut keys = Vec::new();
        for (key, m) in lv.bodies.mobs.iter() {
            let (Some(base), Some(synced)) = (lv.store.base(key), mob_synced_ref(&lv.store, key))
            else {
                continue;
            };
            let mut row = m.seen(base, synced, &rides, None, items);
            stamp_section(&lv.store, key, &mut row);
            rows.push(row);
            keys.push(key);
        }
        let mut index: FxHashMap<u32, u32> = FxHashMap::default(); // LOOKUP
        let mut villagers = Vec::new();
        let mut solids = Vec::new();
        for (slot, row) in rows.iter().enumerate() {
            index.entry(row.id).or_insert(slot as u32);
            if row.may_block_mobs() {
                solids.push(slot as u32);
            }
            if row.species == Species::Villager {
                villagers.push(slot as u32);
            }
        }
        let grid = SeenGrid::new(rows.iter().map(|row| row.bounds));
        let cache = &lp.lv.seen;
        assert_eq!(cache.rows.len(), rows.len(), "seen rows");
        for (row, expected) in cache.rows.iter().zip(&rows) {
            row.assert_same_projection(expected);
        }
        assert_eq!(cache.keys, keys, "seen keys");
        assert_eq!(cache.index, index, "seen index");
        assert_eq!(cache.villagers, villagers, "seen villagers");
        assert_eq!(cache.solids, solids, "seen solids");
        cache.grid.assert_same_projection(&grid);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::native_entity_refs::tests::with_resident_game;
    use crate::game::server_side::lan::tests::put_mob_key;
    use mod_api::__private::entity_types as vt;
    use mod_api::EntityTypeKey;
    use sunrise_core::geometry::Vec3;
    use sunrise_sim::mobs::{Mob, sensor_scan_tests};

    fn put_as(
        game: &mut crate::game::ServerGame<'_>,
        lp: &mut ServerTurn,
        id: u32,
        species: Species,
        type_key: EntityTypeKey,
    ) -> EntityKey {
        let mut mob = Mob::new(sensor_scan_tests::kind(), 0.0);
        let kind = std::sync::Arc::make_mut(&mut mob.kind);
        kind.species = species;
        kind.type_key = type_key;
        put_mob_key(game, lp, id, type_key, Vec3::new(0.5, 64.0, 0.5), mob)
    }

    #[test]
    #[ignore = "daily"]
    fn a_level_keeps_its_seen_cache_across_walks_and_exchanges() {
        with_resident_game(|game| {
            game.with_turn(|game, lp| {
                put_as(game, lp, 1, Species::Cow, vt::COW);
                put_as(game, lp, 2, Species::Sheep, vt::SHEEP);
                let before = seen_rebuild_count();
                for _ in 0..3 {
                    game.server.ordered.round.pass += 1;
                    game.ensure_seen_cache(lp, 1);
                    let parked = std::mem::take(&mut lp.lv.seen);
                    lp.lv.seen = parked;
                }
                assert_eq!(seen_rebuild_count() - before, 1, "one rebuild per level");
                game.assert_seen_matches_rebuild(lp);
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_reinserted_mob_drifts_the_order_epoch_and_rebuilds() {
        with_resident_game(|game| {
            game.with_turn(|game, lp| {
                let key = put_as(game, lp, 1, Species::Cow, vt::COW);
                put_as(game, lp, 2, Species::Sheep, vt::SHEEP);
                game.ensure_seen_cache(lp, 1);
                let before = seen_rebuild_count();
                let mob = lp
                    .common
                    .lv
                    .bodies
                    .mobs
                    .remove(key)
                    .expect("the mob is resident");
                lp.common.lv.bodies.mobs.insert(key, mob);
                game.ensure_seen_cache(lp, 1);
                assert_eq!(seen_rebuild_count() - before, 1);
                assert_eq!(lp.lv.seen.keys.last(), Some(&key));
                game.assert_seen_matches_rebuild(lp);
            });
        });
    }
}
