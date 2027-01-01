//! The mob column's dense slots per species, ascending, kept current by the column's observer hooks.
use super::{Mob, Species};
use crate::store::{
    column::{ColumnObserver, SlotColumn},
    key::EntityKey,
};
use crate::turn_changes::RevisionStamp;

pub const SPECIES_COUNT: usize = 90;

/// A dense, gap-free number for each species; a new variant fails to compile until it gets one.
pub const fn species_index(species: Species) -> usize {
    match species {
        Species::Tadpole => 0,
        Species::ZombieHorse => 1,
        Species::SkeletonHorse => 2,
        Species::Giant => 3,
        Species::Pig => 4,
        Species::Cow => 5,
        Species::Mooshroom => 6,
        Species::Sheep => 7,
        Species::Chicken => 8,
        Species::Rabbit => 9,
        Species::Horse => 10,
        Species::Donkey => 11,
        Species::Mule => 12,
        Species::Llama => 13,
        Species::TraderLlama => 14,
        Species::Goat => 15,
        Species::Panda => 16,
        Species::PolarBear => 17,
        Species::Fox => 18,
        Species::Wolf => 19,
        Species::Cat => 20,
        Species::Ocelot => 21,
        Species::Parrot => 22,
        Species::Bee => 23,
        Species::Turtle => 24,
        Species::Armadillo => 25,
        Species::Frog => 26,
        Species::Axolotl => 27,
        Species::Squid => 28,
        Species::GlowSquid => 29,
        Species::Cod => 30,
        Species::Salmon => 31,
        Species::TropicalFish => 32,
        Species::Pufferfish => 33,
        Species::Dolphin => 34,
        Species::Bat => 35,
        Species::Villager => 36,
        Species::WanderingTrader => 37,
        Species::IronGolem => 38,
        Species::SnowGolem => 39,
        Species::CopperGolem => 40,
        Species::Zombie => 41,
        Species::Husk => 42,
        Species::Drowned => 43,
        Species::ZombieVillager => 44,
        Species::Skeleton => 45,
        Species::Stray => 46,
        Species::Bogged => 47,
        Species::Parched => 48,
        Species::WitherSkeleton => 49,
        Species::Creeper => 50,
        Species::Spider => 51,
        Species::CaveSpider => 52,
        Species::Enderman => 53,
        Species::Endermite => 54,
        Species::Silverfish => 55,
        Species::Slime => 56,
        Species::MagmaCube => 57,
        Species::Witch => 58,
        Species::Phantom => 59,
        Species::Pillager => 60,
        Species::Vindicator => 61,
        Species::Piglin => 62,
        Species::PiglinBrute => 63,
        Species::ZombifiedPiglin => 64,
        Species::Hoglin => 65,
        Species::Zoglin => 66,
        Species::Ghast => 67,
        Species::Blaze => 68,
        Species::Strider => 69,
        Species::Guardian => 70,
        Species::ElderGuardian => 71,
        Species::Shulker => 72,
        Species::Evoker => 73,
        Species::Illusioner => 74,
        Species::Vex => 75,
        Species::Ravager => 76,
        Species::Wither => 77,
        Species::Camel => 78,
        Species::Allay => 79,
        Species::Breeze => 80,
        Species::Sniffer => 81,
        Species::HappyGhast => 82,
        Species::Warden => 83,
        Species::Creaking => 84,
        Species::CamelHusk => 85,
        Species::Nautilus => 86,
        Species::ZombieNautilus => 87,
        Species::SulfurCube => 88,
        Species::Mannequin => 89,
    }
}

/// Each species' dense slots in the mob column, strictly ascending; trusted only while it matches the column.
#[derive(Clone, Debug)]
pub struct SpeciesIndex {
    by_species: Vec<Vec<u32>>,
    dense_species: Vec<Species>,
    tracked_column_id: Option<u64>,
    tracked_len: usize,
    tracked_order_epoch: RevisionStamp,
    tracked_structural_rev: u64,
    /// The column's write revision as of the last hook this index heard.
    tracked_write_rev: RevisionStamp,
    species_rev: u64,
    rebuild_count: u64,
    valid: bool,
    /// Rows granted mutably whose species is checked once their borrows end.
    dirty_slots: Vec<u32>,
    all_dirty: bool,
    /// The bucket a mutable visit is walking, reconciled when it ends or at the next settle.
    visiting: Option<Species>,
}

impl Default for SpeciesIndex {
    fn default() -> Self {
        Self::new()
    }
}

impl SpeciesIndex {
    pub fn new() -> Self {
        Self {
            by_species: vec![Vec::new(); SPECIES_COUNT],
            dense_species: Vec::new(),
            tracked_column_id: None,
            tracked_len: 0,
            tracked_order_epoch: RevisionStamp::ZERO,
            tracked_structural_rev: 0,
            tracked_write_rev: RevisionStamp::ZERO,
            species_rev: 0,
            rebuild_count: 0,
            valid: true,
            dirty_slots: Vec::new(),
            all_dirty: false,
            visiting: None,
        }
    }

    #[inline]
    pub fn slots_of(&self, species: Species) -> &[u32] {
        &self.by_species[species_index(species)]
    }

    /// `species`' bucket for a mutable visit, reconciled against the column once the visit ends.
    #[inline]
    pub fn visit_slots(&mut self, species: Species) -> &[u32] {
        self.visiting = Some(species);
        &self.by_species[species_index(species)]
    }

    /// Bumped by every change to which slots a species holds.
    #[inline]
    pub const fn species_rev(&self) -> u64 {
        self.species_rev
    }

    #[inline]
    pub const fn rebuild_count(&self) -> u64 {
        self.rebuild_count
    }

    /// Whether every bucket is exact for `column`: the same column, every write it made heard, and no pending retype or visit.
    pub fn matches_column(&self, column: &SlotColumn<Mob>) -> bool {
        let values = column.dense_values();
        self.valid
            && !self.all_dirty
            && self.visiting.is_none()
            && self.tracked_write_rev == column.changes().write_rev()
            && self.tracked_column_id == Some(column.column_id())
            && self.tracked_len == column.len()
            && self.tracked_order_epoch == column.order_epoch()
            && self.tracked_structural_rev == column.changes().structural_rev()
            && self.dirty_slots.iter().all(|&slot| {
                let dense = slot as usize;
                values.get(dense).map(Mob::species) == self.dense_species.get(dense).copied()
            })
    }

    /// Rescans `column` in dense order, keeping the buckets' capacity.
    pub fn rebuild_from_column(&mut self, column: &SlotColumn<Mob>) {
        self.clear_buckets();
        self.dense_species.clear();
        for (dense, mob) in column.dense_values().iter().enumerate() {
            let species = mob.species();
            self.by_species[species_index(species)].push(dense as u32);
            self.dense_species.push(species);
        }
        self.tracked_column_id = Some(column.column_id());
        self.tracked_len = column.len();
        self.tracked_order_epoch = column.order_epoch();
        self.tracked_structural_rev = column.changes().structural_rev();
        self.tracked_write_rev = column.changes().write_rev();
        self.valid = true;
        self.dirty_slots.clear();
        self.all_dirty = false;
        self.visiting = None;
        self.rebuild_count = self.rebuild_count.saturating_add(1);
        self.bump_species_rev();
    }

    /// Moves `dense` to the bucket of the species `values` now holds there.
    fn reconcile(&mut self, dense: usize, values: &[Mob]) {
        let (Some(&old), Some(mob)) = (self.dense_species.get(dense), values.get(dense)) else {
            self.valid = false;
            return;
        };
        let new = mob.species();
        if old == new {
            return;
        }
        let slot = dense as u32;
        if !erase_sorted(self.bucket(old), slot) || !insert_sorted(self.bucket(new), slot) {
            self.valid = false;
            return;
        }
        self.dense_species[dense] = new;
        self.bump_species_rev();
    }

    /// Moves every slot of `species`' bucket whose row now holds another species.
    fn reconcile_bucket(&mut self, species: Species, values: &[Mob]) {
        let mut at = 0;
        while let Some(&slot) = self.slots_of(species).get(at) {
            let dense = slot as usize;
            match values.get(dense).map(Mob::species) {
                Some(now) if now == species => at += 1,
                Some(now) => {
                    self.bucket(species).remove(at);
                    if !insert_sorted(self.bucket(now), slot) {
                        self.valid = false;
                        return;
                    }
                    self.dense_species[dense] = now;
                    self.bump_species_rev();
                }
                None => {
                    self.valid = false;
                    return;
                }
            }
        }
    }

    fn clear_buckets(&mut self) {
        for bucket in &mut self.by_species {
            bucket.clear();
        }
    }

    /// Mirrors the column's write step that comes with every hook but a settle.
    fn note_write(&mut self) {
        advance(&mut self.tracked_write_rev.rev, &mut self.valid);
    }

    fn bump_species_rev(&mut self) {
        advance(&mut self.species_rev, &mut self.valid);
    }

    /// Mirrors the column's order step; its rollover opens an epoch the index cannot follow, so it rebuilds.
    fn advance_order(&mut self) {
        advance(&mut self.tracked_order_epoch.rev, &mut self.valid);
        advance(&mut self.tracked_structural_rev, &mut self.valid);
    }

    fn bucket(&mut self, species: Species) -> &mut Vec<u32> {
        &mut self.by_species[species_index(species)]
    }
}

/// Steps a tracked counter; overflow invalidates the index instead of wrapping.
fn advance(counter: &mut u64, valid: &mut bool) {
    match counter.checked_add(1) {
        Some(next) => *counter = next,
        None => *valid = false,
    }
}

/// Inserts `slot` at its ascending position; false when it was already there.
fn insert_sorted(bucket: &mut Vec<u32>, slot: u32) -> bool {
    if bucket.last().is_none_or(|&last| last < slot) {
        bucket.push(slot);
        return true;
    }
    match bucket.binary_search(&slot) {
        Ok(_) => false,
        Err(pos) => {
            bucket.insert(pos, slot);
            true
        }
    }
}

/// Removes `slot`, keeping the rest ascending; false when it was missing.
fn erase_sorted(bucket: &mut Vec<u32>, slot: u32) -> bool {
    match bucket.binary_search(&slot) {
        Ok(pos) => {
            bucket.remove(pos);
            true
        }
        Err(_) => false,
    }
}

impl ColumnObserver<Mob> for SpeciesIndex {
    fn on_insert(&mut self, dense_idx: usize, _key: EntityKey, value: &Mob) {
        self.note_write();
        if !self.valid || dense_idx != self.tracked_len || dense_idx != self.dense_species.len() {
            self.valid = false;
            return;
        }
        let species = value.species();
        self.dense_species.push(species);
        if !insert_sorted(self.bucket(species), dense_idx as u32) {
            self.valid = false;
            return;
        }
        self.tracked_len += 1;
        advance(&mut self.tracked_structural_rev, &mut self.valid);
        self.bump_species_rev();
    }

    fn on_replace(&mut self, dense_idx: usize, _key: EntityKey, old: &Mob, new: &Mob) {
        self.note_write();
        if !self.valid || dense_idx >= self.dense_species.len() {
            self.valid = false;
            return;
        }
        advance(&mut self.tracked_structural_rev, &mut self.valid);
        let old_species = self.dense_species[dense_idx];
        if old_species != old.species() {
            self.valid = false;
            return;
        }
        let new_species = new.species();
        if old_species == new_species {
            return;
        }
        let slot = dense_idx as u32;
        if !erase_sorted(self.bucket(old_species), slot)
            || !insert_sorted(self.bucket(new_species), slot)
        {
            self.valid = false;
            return;
        }
        self.dense_species[dense_idx] = new_species;
        self.bump_species_rev();
    }

    fn on_swap_remove(
        &mut self,
        removed_dense: usize,
        _removed_key: EntityKey,
        removed_value: &Mob,
        moved_tail: Option<(usize, EntityKey, &Mob)>,
    ) {
        self.note_write();
        let len = self.dense_species.len();
        if !self.valid || removed_dense >= len {
            self.valid = false;
            return;
        }
        let removed_species = removed_value.species();
        let hole = removed_dense as u32;
        if self.dense_species[removed_dense] != removed_species
            || !erase_sorted(self.bucket(removed_species), hole)
        {
            self.valid = false;
            return;
        }
        match moved_tail {
            Some((old_tail, _moved_key, moved)) if old_tail != removed_dense => {
                let moved_species = moved.species();
                if old_tail + 1 != len
                    || self.dense_species[old_tail] != moved_species
                    || !erase_sorted(self.bucket(moved_species), old_tail as u32)
                    || !insert_sorted(self.bucket(moved_species), hole)
                {
                    self.valid = false;
                    return;
                }
            }
            Some(_) => {}
            None if removed_dense + 1 == len => {}
            None => {
                self.valid = false;
                return;
            }
        }
        self.dense_species.swap_remove(removed_dense);
        self.tracked_len = self.dense_species.len();
        self.advance_order();
        self.bump_species_rev();
    }

    fn on_grant_mut(&mut self, dense_idx: usize, _key: EntityKey) {
        self.note_write();
        let slot = dense_idx as u32;
        if !self.all_dirty && !self.dirty_slots.contains(&slot) {
            self.dirty_slots.push(slot);
        }
    }

    fn on_grant_all_mut(&mut self, _len: usize) {
        self.note_write();
        self.dirty_slots.clear();
        self.all_dirty = true;
    }

    fn on_clear(&mut self) {
        self.note_write();
        self.clear_buckets();
        self.dense_species.clear();
        self.dirty_slots.clear();
        self.all_dirty = false;
        self.visiting = None;
        self.tracked_len = 0;
        self.advance_order();
        self.bump_species_rev();
    }

    fn on_settle(&mut self, values: &[Mob]) {
        let visiting = self.visiting.take();
        if !self.valid {
            self.dirty_slots.clear();
            self.all_dirty = false;
            return;
        }
        if let Some(species) = visiting {
            self.reconcile_bucket(species, values);
        }
        if self.all_dirty {
            self.all_dirty = false;
            for dense in 0..self.dense_species.len() {
                self.reconcile(dense, values);
            }
        }
        while let Some(slot) = self.dirty_slots.pop() {
            self.reconcile(slot as usize, values);
        }
    }

    fn on_visit_end(&mut self, values: &[Mob]) {
        self.note_write();
        match self.visiting.take() {
            Some(species) if self.valid => self.reconcile_bucket(species, values),
            Some(_) => {}
            None => {
                self.dirty_slots.clear();
                self.all_dirty = true;
            }
        }
    }

    fn clone_box(&self) -> Box<dyn ColumnObserver<Mob>> {
        Box::new(self.clone())
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

impl SlotColumn<Mob> {
    /// An empty mob column that keeps a [`SpeciesIndex`] from its first insert.
    pub fn with_species_index() -> Self {
        let mut column = Self::new();
        column.ensure_species_index();
        column
    }

    /// Attaches the index when missing and rescans the column when the index no longer matches it.
    pub fn ensure_species_index(&mut self) -> &SpeciesIndex {
        if self.observer_ref::<SpeciesIndex>().is_none() {
            assert!(
                !self.has_observer(),
                "the mob column already carries another observer"
            );
            self.attach_observer(Box::new(SpeciesIndex::new()));
        }
        self.settle_observer();
        let stale = !self
            .observer_ref::<SpeciesIndex>()
            .is_some_and(|index| index.matches_column(self));
        if stale {
            let mut index = std::mem::take(
                self.observer_mut::<SpeciesIndex>()
                    .expect("the species index is attached"),
            );
            index.rebuild_from_column(self);
            *self
                .observer_mut::<SpeciesIndex>()
                .expect("the species index is attached") = index;
        }
        self.observer_ref::<SpeciesIndex>()
            .expect("the species index is attached")
    }

    /// `species`' dense slots, ascending; None when no index is attached or it no longer matches.
    pub fn species_slots(&self, species: Species) -> Option<&[u32]> {
        self.observer_ref::<SpeciesIndex>()
            .filter(|index| index.matches_column(self))
            .map(|index| index.slots_of(species))
    }

    /// Replaces `out` with the keys of every `species` mob, in dense order.
    pub fn species_keys_into(&self, species: Species, out: &mut Vec<EntityKey>) {
        out.clear();
        match self.species_slots(species) {
            Some(slots) => {
                let keys = self.dense_keys();
                out.extend(slots.iter().map(|&slot| keys[slot as usize]));
            }
            None => out.extend(
                self.iter()
                    .filter(|(_, mob)| mob.species() == species)
                    .map(|(key, _)| key),
            ),
        }
    }

    pub fn species_keys(&self, species: Species) -> Vec<EntityKey> {
        let mut keys = Vec::with_capacity(self.species_slots(species).map_or(0, <[u32]>::len));
        self.species_keys_into(species, &mut keys);
        keys
    }

    /// Visits every `species` mob in dense order without allocating.
    pub fn for_each_species_mut(
        &mut self,
        species: Species,
        mut visit: impl FnMut(EntityKey, &mut Mob),
    ) {
        self.ensure_species_index();
        let visited = self.visit_dense_slots_mut::<SpeciesIndex>(
            |index| Some(index.visit_slots(species)),
            |key, mob| visit(key, mob),
        );
        if !visited {
            self.iter_mut()
                .filter(|(_, mob)| mob.species() == species)
                .for_each(|(key, mob)| visit(key, mob));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLED: [Species; 4] = [Species::Panda, Species::Fox, Species::Cow, Species::Zombie];

    fn mob(species: Species) -> Mob {
        let mut kind = (*crate::mobs::sensor_scan_tests::kind()).clone();
        kind.species = species;
        Mob::new(std::sync::Arc::new(kind), 0.0)
    }

    fn key(slot: u32) -> EntityKey {
        EntityKey::from_parts(slot, 1)
    }

    fn indexed(species: &[Species]) -> SlotColumn<Mob> {
        let mut col = SlotColumn::<Mob>::with_species_index();
        for (slot, &sp) in species.iter().enumerate() {
            col.insert(key(slot as u32), mob(sp));
        }
        col
    }

    fn scanned(col: &SlotColumn<Mob>, species: Species) -> Vec<EntityKey> {
        col.iter()
            .filter(|(_, m)| m.species() == species)
            .map(|(k, _)| k)
            .collect()
    }

    fn visited(col: &mut SlotColumn<Mob>, species: Species) -> Vec<EntityKey> {
        let mut seen = Vec::new();
        col.for_each_species_mut(species, |k, m| {
            assert_eq!(m.species(), species);
            seen.push(k);
        });
        seen
    }

    fn assert_agrees(col: &mut SlotColumn<Mob>) {
        for sp in SAMPLED {
            let expected = scanned(col, sp);
            assert!(col.species_slots(sp).is_some(), "{sp:?} index went stale");
            assert_eq!(col.species_keys(sp), expected, "{sp:?} keys");
            assert_eq!(visited(col, sp), expected, "{sp:?} visit order");
        }
    }

    #[test]
    fn same_species_tail_moves_into_the_hole_in_ascending_order() {
        let mut col = indexed(&[Species::Panda, Species::Fox, Species::Panda, Species::Panda]);
        assert_eq!(col.species_slots(Species::Panda), Some(&[0, 2, 3][..]));
        col.remove(key(0));
        assert_eq!(col.species_slots(Species::Panda), Some(&[0, 2][..]));
        assert_eq!(col.species_slots(Species::Fox), Some(&[1][..]));
        assert_eq!(col.species_keys(Species::Panda), vec![key(3), key(2)]);
        assert_agrees(&mut col);
    }

    #[test]
    fn other_species_tail_moves_into_the_hole() {
        let mut col = indexed(&[Species::Fox, Species::Panda, Species::Fox, Species::Panda]);
        col.remove(key(0));
        assert_eq!(col.species_slots(Species::Panda), Some(&[0, 1][..]));
        assert_eq!(col.species_slots(Species::Fox), Some(&[2][..]));
        assert_eq!(col.species_keys(Species::Panda), vec![key(3), key(1)]);
        assert_agrees(&mut col);
    }

    #[test]
    fn removing_the_tail_or_the_only_mob_leaves_the_rest() {
        let mut col = indexed(&[Species::Fox, Species::Panda, Species::Panda]);
        col.remove(key(2));
        assert_eq!(col.species_slots(Species::Panda), Some(&[1][..]));
        assert_eq!(col.species_slots(Species::Fox), Some(&[0][..]));
        assert_agrees(&mut col);
        let mut single = indexed(&[Species::Cow]);
        single.remove(key(0));
        assert!(single.is_empty());
        assert_eq!(single.species_slots(Species::Cow), Some(&[][..]));
        assert_agrees(&mut single);
    }

    #[test]
    fn replacing_in_place_moves_the_slot_only_across_species() {
        let mut col = indexed(&[Species::Fox, Species::Panda, Species::Fox]);
        let rev = col.ensure_species_index().species_rev();
        col.insert(key(1), mob(Species::Panda));
        assert_eq!(col.ensure_species_index().species_rev(), rev);
        assert_eq!(col.species_slots(Species::Panda), Some(&[1][..]));
        col.insert(key(0), mob(Species::Panda));
        assert!(col.ensure_species_index().species_rev() > rev);
        assert_eq!(col.species_slots(Species::Panda), Some(&[0, 1][..]));
        assert_eq!(col.species_slots(Species::Fox), Some(&[2][..]));
        assert_agrees(&mut col);
    }

    #[test]
    fn a_late_or_broken_index_is_rebuilt_from_the_column() {
        let kinds = [Species::Zombie, Species::Cow, Species::Zombie, Species::Fox];
        let mut col = SlotColumn::<Mob>::new();
        for (slot, &sp) in kinds.iter().enumerate() {
            col.insert(key(slot as u32), mob(sp));
        }
        assert_eq!(col.species_slots(Species::Zombie), None);
        assert_eq!(
            col.species_keys(Species::Zombie),
            scanned(&col, Species::Zombie)
        );
        assert_eq!(col.ensure_species_index().rebuild_count(), 1);
        assert_eq!(col.species_slots(Species::Zombie), Some(&[0, 2][..]));
        assert_agrees(&mut col);
        col.observer_mut::<SpeciesIndex>().unwrap().valid = false;
        assert_eq!(col.species_slots(Species::Cow), None);
        assert_eq!(col.species_keys(Species::Cow), vec![key(1)]);
        assert_eq!(col.ensure_species_index().rebuild_count(), 2);
        assert_agrees(&mut col);
    }

    #[test]
    fn a_whole_row_overwrite_through_a_grant_is_never_served_stale() {
        let mut col = indexed(&[Species::Panda, Species::Fox, Species::Panda]);
        let rebuilds = col.ensure_species_index().rebuild_count();
        *col.get_mut(key(0)).unwrap() = mob(Species::Villager);
        assert_eq!(col.species_slots(Species::Panda), None);
        assert_eq!(col.species_keys(Species::Villager), vec![key(0)]);
        assert_eq!(col.species_keys(Species::Panda), vec![key(2)]);
        *col.value_at_dense_mut(2).unwrap() = mob(Species::Villager);
        assert_eq!(col.species_slots(Species::Villager), None);
        col.ensure_species_index();
        assert_eq!(col.species_slots(Species::Villager), Some(&[0, 2][..]));
        assert_eq!(col.species_slots(Species::Panda), Some(&[][..]));
        assert_eq!(col.species_slots(Species::Fox), Some(&[1][..]));
        assert_eq!(col.ensure_species_index().rebuild_count(), rebuilds);
        col.get_mut(key(1)).unwrap();
        assert_eq!(col.species_slots(Species::Fox), Some(&[1][..]));
        assert_agrees(&mut col);
    }

    #[test]
    fn a_retype_inside_a_species_visit_moves_the_slot() {
        let mut col = indexed(&[Species::Panda, Species::Fox, Species::Panda]);
        let rebuilds = col.ensure_species_index().rebuild_count();
        col.for_each_species_mut(Species::Panda, |k, m| {
            if k == key(2) {
                *m = mob(Species::Villager);
            }
        });
        assert_eq!(col.species_slots(Species::Panda), Some(&[0][..]));
        assert_eq!(col.species_slots(Species::Villager), Some(&[2][..]));
        assert!(col.visit_dense_slots_mut::<SpeciesIndex>(
            |index| Some(index.slots_of(Species::Panda)),
            |_, m| *m = mob(Species::Villager),
        ));
        assert_eq!(col.species_slots(Species::Villager), None);
        assert_eq!(col.species_keys(Species::Villager), vec![key(0), key(2)]);
        col.ensure_species_index();
        assert_eq!(col.species_slots(Species::Villager), Some(&[0, 2][..]));
        assert_eq!(col.species_slots(Species::Panda), Some(&[][..]));
        assert_eq!(col.ensure_species_index().rebuild_count(), rebuilds);
        assert_agrees(&mut col);
    }

    #[test]
    fn a_bulk_grant_is_reconciled_before_the_index_is_trusted() {
        let mut col = indexed(&[Species::Panda, Species::Fox, Species::Panda, Species::Cow]);
        let rebuilds = col.ensure_species_index().rebuild_count();
        for (_, m) in col.iter_mut() {
            if m.species() == Species::Panda {
                *m = mob(Species::Cow);
            }
        }
        assert_eq!(col.species_slots(Species::Fox), None);
        assert_eq!(col.species_keys(Species::Cow), vec![key(0), key(2), key(3)]);
        col.ensure_species_index();
        assert_eq!(col.species_slots(Species::Cow), Some(&[0, 2, 3][..]));
        assert_eq!(col.species_slots(Species::Panda), Some(&[][..]));
        assert_eq!(col.ensure_species_index().rebuild_count(), rebuilds);
        assert_agrees(&mut col);
    }

    #[test]
    fn an_index_never_matches_another_column_with_the_same_counters() {
        let fox = indexed(&[Species::Fox]);
        let panda = indexed(&[Species::Panda]);
        let detached = fox.observer_ref::<SpeciesIndex>().unwrap().clone();
        assert!(detached.matches_column(&fox));
        assert!(!detached.matches_column(&panda));
        let mut copy = panda.clone();
        assert_eq!(copy.species_slots(Species::Panda), None);
        assert_eq!(copy.species_keys(Species::Panda), vec![key(0)]);
        copy.ensure_species_index();
        assert_eq!(copy.species_slots(Species::Panda), Some(&[0][..]));
        assert_eq!(panda.species_slots(Species::Panda), Some(&[0][..]));
    }

    #[test]
    fn a_retype_before_a_visitor_panics_still_moves_the_slot() {
        let mut col = indexed(&[Species::Panda, Species::Fox, Species::Panda]);
        let rebuilds = col.ensure_species_index().rebuild_count();
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            col.for_each_species_mut(Species::Panda, |k, m| {
                if k == key(0) {
                    *m = mob(Species::Villager);
                    panic!("visitor failed after a retype");
                }
            });
        }));
        assert!(outcome.is_err());
        assert!(
            col.observer_ref::<SpeciesIndex>()
                .unwrap()
                .matches_column(&col)
        );
        assert_eq!(col.species_slots(Species::Panda), Some(&[2][..]));
        assert_eq!(col.species_slots(Species::Villager), Some(&[0][..]));
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            col.visit_dense_slots_mut::<SpeciesIndex>(
                |index| Some(index.visit_slots(Species::Villager)),
                |_, m| {
                    *m = mob(Species::Cow);
                    panic!("visitor failed after a retype");
                },
            )
        }));
        assert!(outcome.is_err());
        assert_eq!(col.species_slots(Species::Villager), Some(&[][..]));
        assert_eq!(col.species_slots(Species::Cow), Some(&[0][..]));
        assert_eq!(col.ensure_species_index().rebuild_count(), rebuilds);
        assert_agrees(&mut col);
    }

    #[test]
    fn a_selector_panic_does_not_end_the_visit_or_advance_write_rev() {
        let mut col = indexed(&[Species::Panda]);
        let rebuilds = col.ensure_species_index().rebuild_count();
        let writes_before = col.changes().write_rev();
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            col.visit_dense_slots_mut::<SpeciesIndex>(
                |idx| {
                    let _ = idx.visit_slots(Species::Panda);
                    panic!("selector failed");
                },
                |_, _| unreachable!(),
            )
        }));
        assert!(outcome.is_err());
        assert_eq!(col.changes().write_rev(), writes_before);
        let detached = col.observer_ref::<SpeciesIndex>().unwrap().clone();
        assert!(!detached.matches_column(&col));
        assert_eq!(col.species_slots(Species::Panda), None);
        *col.get_mut(key(0)).unwrap() = mob(Species::Villager);
        assert!(!detached.matches_column(&col));
        col.ensure_species_index();
        assert_eq!(col.species_slots(Species::Panda), Some(&[][..]));
        assert_eq!(col.species_slots(Species::Villager), Some(&[0][..]));
        assert!(
            col.observer_ref::<SpeciesIndex>()
                .unwrap()
                .matches_column(&col)
        );
        assert_eq!(col.ensure_species_index().rebuild_count(), rebuilds);
        assert!(!detached.matches_column(&col));
        assert_agrees(&mut col);
    }

    #[test]
    fn settling_mid_visit_reconciles_the_visited_bucket() {
        let col = indexed(&[Species::Panda, Species::Fox, Species::Panda]);
        let mut index = col.observer_ref::<SpeciesIndex>().unwrap().clone();
        assert_eq!(index.visit_slots(Species::Panda), &[0, 2]);
        assert!(!index.matches_column(&col));
        let rev = index.species_rev();
        index.on_settle(&[
            mob(Species::Panda),
            mob(Species::Fox),
            mob(Species::Villager),
        ]);
        assert!(index.visiting.is_none());
        assert!(index.valid);
        assert_eq!(index.slots_of(Species::Panda), &[0]);
        assert_eq!(index.slots_of(Species::Villager), &[2]);
        assert_eq!(index.slots_of(Species::Fox), &[1]);
        assert!(index.species_rev() > rev);
    }

    #[test]
    fn a_detached_index_stops_matching_after_an_in_place_write() {
        let mut col = indexed(&[Species::Panda, Species::Fox]);
        col.ensure_species_index();
        let detached = col.observer_ref::<SpeciesIndex>().unwrap().clone();
        assert!(detached.matches_column(&col));
        let counters = |col: &SlotColumn<Mob>| {
            (
                col.column_id(),
                col.len(),
                col.order_epoch(),
                col.changes().structural_rev(),
            )
        };
        let before = counters(&col);
        *col.get_mut(key(0)).unwrap() = mob(Species::Fox);
        assert_eq!(counters(&col), before);
        assert!(!detached.matches_column(&col));
        col.ensure_species_index();
        assert_eq!(col.species_slots(Species::Fox), Some(&[0, 1][..]));
        assert!(!detached.matches_column(&col));
    }

    #[test]
    fn mixed_inserts_replaces_and_removes_stay_in_column_order() {
        let mut col = SlotColumn::<Mob>::with_species_index();
        let rebuilds = col.ensure_species_index().rebuild_count();
        for step in 0u32..240 {
            let slot = (step * 13 + step / 7) % 24;
            let sp = SAMPLED[((step * 5 + slot) % 4) as usize];
            if (step * 7 + 3) % 5 < 3 {
                col.insert(key(slot), mob(sp));
            } else {
                col.remove(key(slot));
            }
            assert_agrees(&mut col);
        }
        assert_eq!(col.ensure_species_index().rebuild_count(), rebuilds);
    }
}
