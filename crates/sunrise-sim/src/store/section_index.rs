use std::ops::RangeInclusive;

use sunrise_core::{
    geometry::{Aabb, Vec3},
    position::SectionPos,
};

use super::{
    barrier::{BarrierActive, StoreBarrier},
    column::{OccupantKey, SlotColumn},
    key::Occupant,
    query::QueryControl,
};
use crate::fast_hash::{FxHashMap, FxHashSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SectionSeat {
    pub section: u64,
    pub at: u32,
}

#[inline]
pub const fn pack_section(pos: SectionPos) -> u64 {
    pos.pack() as u64
}

#[inline]
pub const fn unpack_section(packed: u64) -> SectionPos {
    SectionPos::unpack(packed as i64)
}

#[inline]
pub fn section_for_position(pos: Vec3) -> u64 {
    let sx = (pos.x.floor() as i32) >> 4;
    let sy = (pos.y.floor() as i32) >> 4;
    let sz = (pos.z.floor() as i32) >> 4;
    pack_section(SectionPos::new(sx, sy, sz))
}

/// How far an entity's box may reach past its section (vanilla `EntitySectionStorage`'s 2.0 query margin).
pub const MAX_ENTITY_RADIUS: f64 = 2.0;

#[inline]
fn section_coord(v: f64) -> i32 {
    (v.floor() as i32) >> 4
}

/// The section corners covering `bounds`, by the rule `section_for_position` uses.
pub fn section_bounds_for_aabb(bounds: Aabb) -> (SectionPos, SectionPos) {
    section_bounds_for_aabb_inflated(bounds, 0.0)
}

/// The section corners covering `bounds` grown by `radius` on every side.
pub fn section_bounds_for_aabb_inflated(bounds: Aabb, radius: f64) -> (SectionPos, SectionPos) {
    let min = bounds.min_position();
    let max = bounds.max_position();
    (
        SectionPos::new(
            section_coord(min.x - radius),
            section_coord(min.y - radius),
            section_coord(min.z - radius),
        ),
        SectionPos::new(
            section_coord(max.x + radius),
            section_coord(max.y + radius),
            section_coord(max.z + radius),
        ),
    )
}

/// Box cells walked one by one even when fewer sections are occupied.
const DENSE_WALK_CELLS: u64 = 64;

/// The first coordinate the dense walk meets in `lo..=hi` that a key field of `bits` bits holds as `packed` (keys wrap, so a section far out packs as a nearer one); `by_key_order` walks the non-negative coordinates first, as z and y do.
fn first_coordinate(packed: i32, lo: i32, hi: i32, bits: u32, by_key_order: bool) -> Option<i32> {
    let at_or_after = |from: i64, to: i64| {
        let alias = from + (i64::from(packed) - from).rem_euclid(1 << bits);
        (alias <= to).then_some(alias)
    };
    let (lo, hi) = (i64::from(lo), i64::from(hi));
    let found = if by_key_order && lo < 0 && hi >= 0 {
        at_or_after(0, hi).or_else(|| at_or_after(lo, -1))
    } else {
        at_or_after(lo, hi)
    };
    found.map(|alias| alias as i32)
}

/// `lo..=hi` in vanilla's packed-key order: non-negative coordinates first, then negative ones.
fn unsigned_order(lo: i32, hi: i32) -> [RangeInclusive<i32>; 2] {
    if lo >= 0 || hi < 0 {
        [lo..=hi, 1..=0]
    } else {
        [0..=hi, lo..=-1]
    }
}

#[derive(Clone, Debug)]
struct SectionBucket<O> {
    entries: Vec<Option<O>>,
    live: usize,
    tombstones: usize,
}

impl<O> Default for SectionBucket<O> {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
            live: 0,
            tombstones: 0,
        }
    }
}

#[derive(Clone, Debug)]
pub struct SectionIndex<O: Occupant> {
    seats: SlotColumn<SectionSeat>,
    other: FxHashMap<O, SectionSeat>,
    sections: FxHashMap<u64, SectionBucket<O>>,
    dirty_sections: FxHashSet<u64>,
    live: usize,
    tombstones: usize,
}

impl<O: Occupant> Default for SectionIndex<O> {
    fn default() -> Self {
        Self::new()
    }
}

impl<O: Occupant> SectionIndex<O> {
    pub fn new() -> Self {
        Self {
            seats: SlotColumn::new(),
            other: FxHashMap::default(),
            sections: FxHashMap::default(),
            dirty_sections: FxHashSet::default(),
            live: 0,
            tombstones: 0,
        }
    }

    #[inline]
    pub const fn len(&self) -> usize {
        self.live
    }

    #[inline]
    pub const fn is_empty(&self) -> bool {
        self.live == 0
    }

    #[inline]
    pub fn section_count(&self) -> usize {
        self.sections.len()
    }

    #[inline]
    pub const fn tombstone_count(&self) -> usize {
        self.tombstones
    }

    #[inline]
    pub fn needs_compact(&self) -> bool {
        !self.dirty_sections.is_empty() || self.seats.needs_compact()
    }

    pub fn section_len(&self, section: u64) -> usize {
        self.sections.get(&section).map_or(0, |b| b.live)
    }

    pub fn iter_section(&self, section: u64) -> impl Iterator<Item = O> + '_ {
        self.sections
            .get(&section)
            .into_iter()
            .flat_map(|bucket| bucket.entries.iter().copied().flatten())
    }

    pub fn iter_section_pos(&self, pos: SectionPos) -> impl Iterator<Item = O> + '_ {
        self.iter_section(pack_section(pos))
    }

    pub fn iter_sections_in_box(&self, min: SectionPos, max: SectionPos) -> Vec<O> {
        let mut out = Vec::new();
        for sx in min.x..=max.x {
            for sy in min.y..=max.y {
                for sz in min.z..=max.z {
                    out.extend(self.iter_section(pack_section(SectionPos::new(sx, sy, sz))));
                }
            }
        }
        out
    }

    /// Visits every occupant of the sections in the box in vanilla `forEachAccessibleNonEmptySection` order: x, then z and y by packed key.
    pub fn visit_sections_in_box(
        &self,
        min: SectionPos,
        max: SectionPos,
        visit: impl FnMut(O) -> QueryControl,
    ) -> QueryControl {
        if self.live == 0 {
            return QueryControl::Continue;
        }
        // A box with more cells than there are occupied sections walks the occupied ones instead.
        let cells = [(min.x, max.x), (min.y, max.y), (min.z, max.z)]
            .into_iter()
            .fold(1u64, |cells, (lo, hi)| {
                cells.saturating_mul((i64::from(hi) - i64::from(lo) + 1).max(0) as u64)
            });
        if cells > (self.sections.len() as u64).max(DENSE_WALK_CELLS) {
            return self.visit_occupied_in_box(min, max, visit);
        }
        self.visit_dense_in_box(min, max, visit)
    }

    /// `visit_sections_in_box` one cell at a time.
    fn visit_dense_in_box(
        &self,
        min: SectionPos,
        max: SectionPos,
        mut visit: impl FnMut(O) -> QueryControl,
    ) -> QueryControl {
        for sx in min.x..=max.x {
            for sz in unsigned_order(min.z, max.z).into_iter().flatten() {
                for sy in unsigned_order(min.y, max.y).into_iter().flatten() {
                    let Some(bucket) = self
                        .sections
                        .get(&pack_section(SectionPos::new(sx, sy, sz)))
                    else {
                        continue;
                    };
                    for o in bucket.entries.iter().copied().flatten() {
                        if visit(o) == QueryControl::Stop {
                            return QueryControl::Stop;
                        }
                    }
                }
            }
        }
        QueryControl::Continue
    }

    /// `visit_sections_in_box` over the occupied sections only, in the same order, finding the keys that wrap as the dense walk does.
    fn visit_occupied_in_box(
        &self,
        min: SectionPos,
        max: SectionPos,
        mut visit: impl FnMut(O) -> QueryControl,
    ) -> QueryControl {
        let mut found: Vec<_> = self
            .sections
            .iter()
            .filter_map(|(&section, bucket)| {
                let at = unpack_section(section);
                let x = first_coordinate(at.x, min.x, max.x, 22, false)?;
                let z = first_coordinate(at.z, min.z, max.z, 22, true)?;
                let y = first_coordinate(at.y, min.y, max.y, 20, true)?;
                Some(((x, z as u32, y as u32), bucket))
            })
            .collect();
        found.sort_unstable_by_key(|(order, _)| *order);
        for (_, bucket) in found {
            for o in bucket.entries.iter().copied().flatten() {
                if visit(o) == QueryControl::Stop {
                    return QueryControl::Stop;
                }
            }
        }
        QueryControl::Continue
    }

    /// Visits the occupants of every section an entity touching `bounds` can live in.
    pub fn visit_sections_in_aabb(
        &self,
        bounds: Aabb,
        visit: impl FnMut(O) -> QueryControl,
    ) -> QueryControl {
        let (min, max) = section_bounds_for_aabb_inflated(bounds, MAX_ENTITY_RADIUS);
        self.visit_sections_in_box(min, max, visit)
    }
}

impl<O: OccupantKey> SectionIndex<O> {
    #[inline]
    pub fn section_of(&self, o: O) -> Option<SectionSeat> {
        match o.entity_key() {
            Some(key) => self.seats.get(key).copied(),
            None => self.other.get(&o).copied(),
        }
    }

    fn set_seat(&mut self, o: O, seat: SectionSeat) {
        match o.entity_key() {
            Some(key) => {
                self.seats.insert(key, seat);
            }
            None => {
                self.other.insert(o, seat);
            }
        }
    }

    fn take_seat(&mut self, o: O) -> Option<SectionSeat> {
        match o.entity_key() {
            Some(key) => self.seats.remove(key),
            None => self.other.remove(&o),
        }
    }

    pub fn insert(&mut self, o: O, section: u64) -> SectionSeat {
        if let Some(existing) = self.section_of(o) {
            if existing.section == section {
                return existing;
            }
            return self.move_section(o, section).map_or(existing, |(_, to)| to);
        }
        let bucket = self.sections.entry(section).or_default();
        let at = u32::try_from(bucket.entries.len()).expect("section entry index overflow");
        bucket.entries.push(Some(o));
        bucket.live += 1;
        self.live += 1;
        let seat = SectionSeat { section, at };
        self.set_seat(o, seat);
        seat
    }

    pub fn remove(&mut self, o: O, _barrier: &StoreBarrier) -> Option<SectionSeat> {
        let seat = self.take_seat(o)?;
        self.tombstone_slot(seat);
        Some(seat)
    }

    pub fn move_section(&mut self, o: O, to_section: u64) -> Option<(SectionSeat, SectionSeat)> {
        let from = self.section_of(o)?;
        if from.section == to_section {
            return None;
        }
        self.tombstone_slot(from);
        let to_bucket = self.sections.entry(to_section).or_default();
        let at = u32::try_from(to_bucket.entries.len()).expect("section entry index overflow");
        to_bucket.entries.push(Some(o));
        to_bucket.live += 1;
        self.live += 1;
        let to = SectionSeat {
            section: to_section,
            at,
        };
        self.set_seat(o, to);
        Some((from, to))
    }

    pub fn undo_insert(&mut self, o: O, seat: SectionSeat) {
        self.take_seat(o);
        self.revoke_appended_slot(seat);
    }

    pub fn undo_remove(&mut self, o: O, seat: SectionSeat) {
        self.restore_tombstone_slot(o, seat);
        self.set_seat(o, seat);
    }

    pub fn undo_move(&mut self, o: O, from: SectionSeat, to: SectionSeat) {
        self.revoke_appended_slot(to);
        self.restore_tombstone_slot(o, from);
        self.set_seat(o, from);
    }

    pub fn compact(&mut self, barrier: &StoreBarrier) -> Result<usize, BarrierActive> {
        barrier.check_compact()?;
        if !self.needs_compact() {
            return Ok(0);
        }
        let mut reclaimed = 0;
        if !self.dirty_sections.is_empty() {
            let dirty: Vec<u64> = self.dirty_sections.drain().collect();
            for section in dirty {
                let mut updates = Vec::new();
                let remove_empty = match self.sections.get_mut(&section) {
                    Some(bucket) if bucket.live == 0 => {
                        reclaimed += bucket.tombstones;
                        self.tombstones -= bucket.tombstones;
                        true
                    }
                    Some(bucket) if bucket.tombstones > 0 => {
                        let mut write = 0usize;
                        for read in 0..bucket.entries.len() {
                            if let Some(occ) = bucket.entries[read] {
                                if write != read {
                                    bucket.entries[write] = Some(occ);
                                    updates.push((occ, write as u32));
                                }
                                write += 1;
                            }
                        }
                        let dropped = bucket.entries.len() - write;
                        bucket.entries.truncate(write);
                        reclaimed += dropped;
                        self.tombstones -= bucket.tombstones;
                        bucket.tombstones = 0;
                        false
                    }
                    _ => false,
                };
                if remove_empty {
                    self.sections.remove(&section);
                } else {
                    for (occ, new_at) in updates {
                        self.set_seat(
                            occ,
                            SectionSeat {
                                section,
                                at: new_at,
                            },
                        );
                    }
                }
            }
        }
        self.seats.compact(barrier)?;
        Ok(reclaimed)
    }

    fn tombstone_slot(&mut self, seat: SectionSeat) {
        if let Some(bucket) = self.sections.get_mut(&seat.section)
            && let Some(slot) = bucket.entries.get_mut(seat.at as usize)
            && slot.take().is_some()
        {
            bucket.live -= 1;
            bucket.tombstones += 1;
            self.live -= 1;
            self.tombstones += 1;
            self.dirty_sections.insert(seat.section);
        }
    }

    fn revoke_appended_slot(&mut self, seat: SectionSeat) {
        if let Some(bucket) = self.sections.get_mut(&seat.section) {
            let idx = seat.at as usize;
            if idx + 1 == bucket.entries.len() {
                if bucket.entries.pop().flatten().is_some() {
                    bucket.live -= 1;
                    self.live -= 1;
                }
                if bucket.live == 0 {
                    self.dirty_sections.insert(seat.section);
                }
            } else if let Some(slot) = bucket.entries.get_mut(idx)
                && slot.take().is_some()
            {
                bucket.live -= 1;
                bucket.tombstones += 1;
                self.live -= 1;
                self.tombstones += 1;
                self.dirty_sections.insert(seat.section);
            }
        }
    }

    fn restore_tombstone_slot(&mut self, o: O, seat: SectionSeat) {
        let bucket = self.sections.entry(seat.section).or_default();
        let idx = seat.at as usize;
        debug_assert!(idx < bucket.entries.len() && bucket.entries[idx].is_none());
        if idx < bucket.entries.len() && bucket.entries[idx].is_none() {
            bucket.entries[idx] = Some(o);
            bucket.live += 1;
            bucket.tombstones -= 1;
            self.live += 1;
            self.tombstones -= 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::key::EntityKey;

    fn collect(walk: impl FnOnce(&mut dyn FnMut(EntityKey) -> QueryControl)) -> Vec<u32> {
        let mut found = Vec::new();
        walk(&mut |key| {
            found.push(key.slot());
            QueryControl::Continue
        });
        found
    }

    #[test]
    fn a_huge_box_walks_occupied_sections_in_the_dense_walk_order() {
        let mut index = SectionIndex::<EntityKey>::new();
        let at = [
            (1, -1, 0),
            (-1, 0, 0),
            (0, 0, -1),
            (0, -1, 0),
            (0, 1, 0),
            (0, 0, 1),
            (0, 0, 0),
        ];
        for (slot, (x, y, z)) in at.into_iter().enumerate() {
            let key = EntityKey::from_parts(slot as u32, 0);
            index.insert(key, pack_section(SectionPos::new(x, y, z)));
        }
        let (min, max) = (SectionPos::new(-1, -1, -1), SectionPos::new(1, 1, 1));
        let dense = collect(|visit| {
            index.visit_sections_in_box(min, max, visit);
        });
        assert_eq!(dense, vec![1, 6, 4, 3, 5, 2, 0]);
        let occupied = collect(|visit| {
            index.visit_occupied_in_box(min, max, visit);
        });
        assert_eq!(occupied, dense);
        // Cell by cell this box would never finish.
        let huge = Aabb::new(
            Vec3::new(-1e300, -1e300, -1e300),
            Vec3::new(1e300, 1e300, 1e300),
        );
        let walked = collect(|visit| {
            index.visit_sections_in_aabb(huge, visit);
        });
        // Wider than the key's x range, so the dense walk meets x = 0 and 1 at the low bound before x = -1.
        assert_eq!(walked, vec![6, 4, 3, 5, 2, 0, 1]);
        let mut seen = 0;
        let control = index.visit_sections_in_aabb(huge, |_| {
            seen += 1;
            QueryControl::Stop
        });
        assert_eq!((control, seen), (QueryControl::Stop, 1));
    }

    #[test]
    fn the_occupied_walk_finds_sections_whose_keys_wrap() {
        let mut index = SectionIndex::<EntityKey>::new();
        // Section y 562500 and -562500 do not fit the key's 20 bits; the dense walk finds them by the key.
        let at = [
            (1, 562_500, 0),
            (0, -562_500, 1),
            (0, 562_501, 0),
            (2, 3, 0),
        ];
        for (slot, (x, y, z)) in at.into_iter().enumerate() {
            let key = EntityKey::from_parts(slot as u32, 0);
            index.insert(key, pack_section(SectionPos::new(x, y, z)));
        }
        for (low, high) in [(562_498, 562_503), (-562_503, -562_498)] {
            let (min, max) = (SectionPos::new(-1, low, -1), SectionPos::new(7, high, 2));
            let dense = collect(|visit| {
                index.visit_dense_in_box(min, max, visit);
            });
            assert!(!dense.is_empty());
            let occupied = collect(|visit| {
                index.visit_occupied_in_box(min, max, visit);
            });
            assert_eq!(occupied, dense);
            let entered = collect(|visit| {
                index.visit_sections_in_box(min, max, visit);
            });
            assert_eq!(entered, dense);
        }
        // An entity box at Y = 9,000,000 and one at Y = -9,000,000, each in a query of more than 64 cells.
        for y in [9_000_000.0, -9_000_000.0] {
            let bounds = Aabb::new(
                Vec3::new(0.0, y - 10.0, 0.0),
                Vec3::new(100.0, y + 40.0, 20.0),
            );
            let (min, max) = section_bounds_for_aabb_inflated(bounds, MAX_ENTITY_RADIUS);
            let dense = collect(|visit| {
                index.visit_dense_in_box(min, max, visit);
            });
            let walked = collect(|visit| {
                index.visit_sections_in_aabb(bounds, visit);
            });
            assert_eq!(walked, dense);
            assert!(!walked.is_empty());
        }
        let huge = Aabb::new(
            Vec3::new(-1e300, -1e300, -1e300),
            Vec3::new(1e300, 1e300, 1e300),
        );
        let mut all = collect(|visit| {
            index.visit_sections_in_aabb(huge, visit);
        });
        all.sort_unstable();
        assert_eq!(all, vec![0, 1, 2, 3], "each section once");
    }

    #[test]
    fn the_occupied_walk_meets_each_section_where_the_dense_walk_first_does() {
        let mut index = SectionIndex::<EntityKey>::new();
        // Y = -16,777,227 and -16,777,195 are sections -1048577 and -1048575, which the key stores as -1 and 1.
        let at = [
            (0, -1_048_577, 0),
            (0, -1_048_575, 0),
            (0, 5, 0),
            (0, -5, 0),
        ];
        for (slot, (x, y, z)) in at.into_iter().enumerate() {
            let key = EntityKey::from_parts(slot as u32, 0);
            index.insert(key, pack_section(SectionPos::new(x, y, z)));
        }
        let boxes = [
            (-1_048_580, -1),
            (-1_048_580, -1_048_570),
            (-1_048_582, 6),
            (-1_048_582, 1_048_580),
        ];
        for (low, high) in boxes {
            let (min, max) = (SectionPos::new(0, low, 0), SectionPos::new(0, high, 0));
            let mut dense = collect(|visit| {
                index.visit_dense_in_box(min, max, visit);
            });
            let mut seen = Vec::new();
            dense.retain(|slot| {
                let first = !seen.contains(slot);
                seen.push(*slot);
                first
            });
            let occupied = collect(|visit| {
                index.visit_occupied_in_box(min, max, visit);
            });
            assert_eq!(occupied, dense, "box y {low}..={high}");
            let mut first = Vec::new();
            index.visit_occupied_in_box(min, max, |key| {
                first.push(key.slot());
                QueryControl::Stop
            });
            assert_eq!(
                first,
                dense[..1],
                "box y {low}..={high} stopping at the first"
            );
        }
    }
}
