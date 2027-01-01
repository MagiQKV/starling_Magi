//! The tick's mob snapshot indexed by where the boxes are, so a box query
//! (`LivingEntity.pushEntities`) reads the mobs near it instead of every
//! mob, and still meets them in snapshot order.
use std::collections::BTreeMap;

use crate::fast_hash::FxHashMap;
use sunrise_core::geometry::{Aabb, Axis};

/// Width of a grid column, in blocks.
const CELL: f64 = 4.0;

/// Snapshot indices by the column holding each box's minimum corner.
#[derive(Default)]
pub struct SeenGrid {
    cells: FxHashMap<(i32, i32), Vec<u32>>, // LOOKUP
    /// Recycled cell vectors kept across [`Self::rebuild`] calls to avoid per-tick allocations.
    free_lists: Vec<Vec<u32>>,
    cell_of: Vec<(i32, i32)>,
    /// The widest box (along x or z) the grid has held: no box reaches
    /// further than this past its minimum corner.
    reach: f64,
    /// The entries a query counts when it decides to scan them all instead (at least the grid's
    /// own): a grid of part of a list answers as the whole list's would.
    entries: usize,
    /// Moves whenever a column's members, the reach or the entry count change, never wrapping.
    epoch: u64,
}

fn column(x: f64, z: f64) -> (i32, i32) {
    ((x / CELL).floor() as i32, (z / CELL).floor() as i32)
}
fn corner(b: Aabb) -> (i32, i32) {
    column(b.min(Axis::X), b.min(Axis::Z))
}
fn width(b: Aabb) -> f64 {
    (b.max(Axis::X) - b.min(Axis::X)).max(b.max(Axis::Z) - b.min(Axis::Z))
}

/// The multiset of widths in a retained projection.
pub struct SnapshotWidths(BTreeMap<u64, usize>);

impl SnapshotWidths {
    fn key(bounds: Aabb) -> Option<u64> {
        let width = width(bounds);
        if !width.is_finite() || width.to_bits() == (-0.0_f64).to_bits() {
            return None;
        }
        Some(width.max(0.0).to_bits())
    }

    pub fn new(boxes: impl Iterator<Item = Aabb>) -> Option<Self> {
        let mut widths = BTreeMap::new(); // LOOKUP
        for bounds in boxes {
            *widths.entry(Self::key(bounds)?).or_insert(0) += 1;
        }
        Some(Self(widths))
    }

    pub fn accepts(bounds: Aabb) -> bool {
        Self::key(bounds).is_some()
    }

    pub fn replace(&mut self, old: Aabb, new: Aabb) -> Option<()> {
        let old = Self::key(old)?;
        let new = Self::key(new)?;
        if old != new {
            let count = self.0.get_mut(&old)?;
            *count -= 1;
            if *count == 0 {
                self.0.remove(&old);
            }
            *self.0.entry(new).or_insert(0) += 1;
        }
        Some(())
    }
}

impl SeenGrid {
    #[cfg(any(test, feature = "test-support"))]
    pub fn assert_same_projection(&self, expected: &Self) {
        assert_eq!(self.cell_of, expected.cell_of, "snapshot columns");
        assert!(
            self.reach >= expected.reach,
            "grid reach: {} < {}",
            self.reach,
            expected.reach
        );
        assert_eq!(self.bounds().1, expected.bounds().1, "grid entry count");
        // ORDER-FREE: asserts each column
        for (at, slots) in self.cells.iter().filter(|(_, slots)| !slots.is_empty()) {
            assert_eq!(Some(slots), expected.cells.get(at), "grid column {at:?}");
        }
        assert_eq!(
            self.cells
                .values()
                .filter(|slots| !slots.is_empty())
                .count(),
            expected
                .cells
                .values()
                .filter(|slots| !slots.is_empty())
                .count(),
            "occupied grid columns"
        );
    }

    /// The membership epoch: equal values answer every [`Self::candidates`] query alike.
    pub const fn epoch(&self) -> u64 {
        self.epoch
    }
    fn bump(&mut self) {
        self.epoch = self.epoch.checked_add(1).expect("seen grid epoch overflow");
    }
    /// The boxes of the snapshot's entries, in order.
    pub fn new(boxes: impl Iterator<Item = Aabb>) -> Self {
        let mut grid = Self::default();
        grid.rebuild(boxes);
        grid
    }
    /// Replaces the grid's contents with `boxes` while reusing the hash map,
    /// `cell_of` buffer, and pooled cell vectors across ticks.
    pub fn rebuild(&mut self, boxes: impl Iterator<Item = Aabb>) {
        // ORDER-FREE: pooled buffers, order reaches no output
        for (_, mut list) in self.cells.drain() {
            list.clear();
            self.free_lists.push(list);
        }
        self.cell_of.clear();
        self.reach = 0.0;
        self.entries = 0;
        for (i, b) in boxes.enumerate() {
            let at = corner(b);
            self.reach = self.reach.max(width(b));
            let free = &mut self.free_lists;
            self.cells
                .entry(at)
                .or_insert_with(|| free.pop().unwrap_or_default())
                .push(i as u32);
            self.cell_of.push(at);
        }
        self.bump();
    }
    /// The widest box and the entries it has, for a grid of part of its entries that must meet
    /// the same entries in the same order (the server's parallel mob tick).
    pub fn bounds(&self) -> (f64, usize) {
        (self.reach, self.cell_of.len().max(self.entries))
    }
    /// [`Self::bounds`] of the grid of `boxes`, without building it.
    pub fn bounds_of(boxes: impl Iterator<Item = Aabb>) -> (f64, usize) {
        boxes.fold((0.0_f64, 0), |(reach, n), b| (reach.max(width(b)), n + 1))
    }
    /// Answer queries as a grid of `bounds` would: as wide a margin, and a scan past as many
    /// entries.
    pub fn answering_as(mut self, (reach, entries): (f64, usize)) -> Self {
        self.reach = self.reach.max(reach);
        self.entries = entries;
        self.bump();
        self
    }
    /// Entry `i`'s box is now `b` (the mob moved or resized).
    pub fn update(&mut self, i: usize, b: Aabb) {
        let reach = self.reach.max(width(b));
        let widened = reach.to_bits() != self.reach.to_bits();
        self.reach = reach;
        let at = corner(b);
        let old = std::mem::replace(&mut self.cell_of[i], at);
        if old == at {
            if widened {
                self.bump();
            }
            return;
        }
        self.bump();
        self.drop_slot(old, i as u32);
        let free = &mut self.free_lists;
        let list = self
            .cells
            .entry(at)
            .or_insert_with(|| free.pop().unwrap_or_default());
        let idx = match list.binary_search(&(i as u32)) {
            Ok(k) | Err(k) => k,
        };
        list.insert(idx, i as u32);
    }
    /// Takes `slot` out of column `at`, and recycles the column's vector when that empties it.
    fn drop_slot(&mut self, at: (i32, i32), slot: u32) {
        let Some(list) = self.cells.get_mut(&at) else {
            return;
        };
        let Ok(k) = list.binary_search(&slot) else {
            return;
        };
        list.remove(k);
        if list.is_empty()
            && let Some(list) = self.cells.remove(&at)
        {
            self.free_lists.push(list);
        }
    }
    /// Appends a new last entry with box `b`.
    pub fn push(&mut self, b: Aabb) {
        let i = self.cell_of.len() as u32;
        let at = corner(b);
        self.reach = self.reach.max(width(b));
        let free = &mut self.free_lists;
        self.cells
            .entry(at)
            .or_insert_with(|| free.pop().unwrap_or_default())
            .push(i);
        self.cell_of.push(at);
        self.entries += 1;
        self.bump();
    }
    /// Removes entry `i` and shifts every later entry down by one, as `Vec::remove` does to the snapshot.
    pub fn remove_and_shift(&mut self, i: usize) {
        if i >= self.cell_of.len() {
            return;
        }
        let last = i + 1 == self.cell_of.len();
        let old = if last {
            self.cell_of.pop().expect("a last entry exists")
        } else {
            self.cell_of.remove(i)
        };
        let target = i as u32;
        self.bump();
        self.drop_slot(old, target);
        if last {
            self.entries = self.entries.saturating_sub(1);
            return;
        }
        // ORDER-FREE: each column is shifted on its own
        for list in self.cells.values_mut() {
            let from = list.partition_point(|&slot| slot <= target);
            for slot in &mut list[from..] {
                *slot -= 1;
            }
        }
        self.entries = self.entries.saturating_sub(1);
    }
    /// Reset cell search reach to the widest bound in the current projection.
    pub fn reset_reach(&mut self, widths: &SnapshotWidths) {
        let reach = widths
            .0
            .last_key_value()
            .map_or(0.0, |(&key, _)| f64::from_bits(key));
        if reach.to_bits() != self.reach.to_bits() {
            self.reach = reach;
            self.bump();
        }
    }
    /// The indices, ascending, of every entry whose box can meet `area`
    /// (a superset: callers still test it). False when the area spans more
    /// columns than the grid has entries (at least 64), or is not finite:
    /// scan them all.
    pub fn candidates(&self, area: Aabb, out: &mut Vec<u32>) -> bool {
        out.clear();
        // A box meets `area` only if its minimum corner is below area.max
        // and within `reach` (plus a margin for rounding) of area.min.
        let margin = self.reach + 1.0;
        let min_x = area.min(Axis::X) - margin;
        let min_z = area.min(Axis::Z) - margin;
        let max_x = area.max(Axis::X);
        let max_z = area.max(Axis::Z);
        if !min_x.is_finite() || !min_z.is_finite() || !max_x.is_finite() || !max_z.is_finite() {
            return false;
        }
        let lo = column(min_x, min_z);
        let hi = column(max_x, max_z);
        let span = |a: i32, b: i32| i64::from(b) - i64::from(a) + 1;
        let (nx, nz) = (span(lo.0, hi.0), span(lo.1, hi.1));
        let max_cells = (self.cell_of.len().max(self.entries) as i64).max(64);
        if nx < 1 || nz < 1 || nx.saturating_mul(nz) > max_cells {
            return false;
        }
        let mut slices = [&[][..]; 16];
        let mut num_slices = 0;
        let mut overflow = false;
        for x in lo.0..=hi.0 {
            for z in lo.1..=hi.1 {
                if let Some(list) = self.cells.get(&(x, z))
                    && !list.is_empty()
                {
                    if num_slices < slices.len() {
                        slices[num_slices] = list.as_slice();
                        num_slices += 1;
                    } else {
                        overflow = true;
                        out.extend_from_slice(list);
                    }
                }
            }
        }
        if overflow {
            for s in &slices[..num_slices] {
                out.extend_from_slice(s);
            }
            out.sort_unstable();
            return true;
        }
        merge_slices(&slices[..num_slices], out);
        true
    }
}

fn merge_2(s0: &[u32], s1: &[u32], out: &mut Vec<u32>) {
    out.reserve(s0.len() + s1.len());
    let (mut i, mut j) = (0, 0);
    while i < s0.len() && j < s1.len() {
        if s0[i] < s1[j] {
            out.push(s0[i]);
            i += 1;
        } else {
            out.push(s1[j]);
            j += 1;
        }
    }
    out.extend_from_slice(&s0[i..]);
    out.extend_from_slice(&s1[j..]);
}

fn merge_slices(slices: &[&[u32]], out: &mut Vec<u32>) {
    match slices.len() {
        0 => {}
        1 => out.extend_from_slice(slices[0]),
        2 => merge_2(slices[0], slices[1], out),
        3 => {
            let (mut i, mut j, mut k) = (0, 0, 0);
            let (s0, s1, s2) = (slices[0], slices[1], slices[2]);
            out.reserve(s0.len() + s1.len() + s2.len());
            while i < s0.len() || j < s1.len() || k < s2.len() {
                let v0 = if i < s0.len() { s0[i] } else { u32::MAX };
                let v1 = if j < s1.len() { s1[j] } else { u32::MAX };
                let v2 = if k < s2.len() { s2[k] } else { u32::MAX };
                if v0 <= v1 && v0 <= v2 {
                    out.push(v0);
                    i += 1;
                } else if v1 <= v2 {
                    out.push(v1);
                    j += 1;
                } else {
                    out.push(v2);
                    k += 1;
                }
            }
        }
        4 => {
            let (mut i, mut j, mut k, mut l) = (0, 0, 0, 0);
            let (s0, s1, s2, s3) = (slices[0], slices[1], slices[2], slices[3]);
            out.reserve(s0.len() + s1.len() + s2.len() + s3.len());
            while i < s0.len() || j < s1.len() || k < s2.len() || l < s3.len() {
                let v0 = if i < s0.len() { s0[i] } else { u32::MAX };
                let v1 = if j < s1.len() { s1[j] } else { u32::MAX };
                let v2 = if k < s2.len() { s2[k] } else { u32::MAX };
                let v3 = if l < s3.len() { s3[l] } else { u32::MAX };
                if v0 <= v1 && v0 <= v2 && v0 <= v3 {
                    out.push(v0);
                    i += 1;
                } else if v1 <= v2 && v1 <= v3 {
                    out.push(v1);
                    j += 1;
                } else if v2 <= v3 {
                    out.push(v2);
                    k += 1;
                } else {
                    out.push(v3);
                    l += 1;
                }
            }
        }
        _ => {
            for s in slices {
                out.extend_from_slice(s);
            }
            out.sort_unstable();
        }
    }
}

impl super::BoxReach {
    /// The box that holds the box of each mob this was worked out for, standing at `at`: an
    /// area clear of it is one [`super::BoxReach::may_meet`] turns away.
    pub fn around(self, at: sunrise_core::geometry::Vec3) -> Aabb {
        use sunrise_core::geometry::Vec3;
        let (w, b, h) = (self.half_width, self.below, self.height);
        Aabb::new(
            Vec3::new(at.x - w, at.y - b, at.z - w),
            Vec3::new(at.x + w, at.y + h, at.z + w),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sunrise_core::geometry::Vec3;

    fn boxed(x: f64, y: f64, z: f64, w: f64) -> Aabb {
        Aabb::new(Vec3::new(x, y, z), Vec3::new(x + w, y + 1.8, z + w))
    }

    #[test]
    fn projection_comparison_ignores_empty_columns() {
        let old = boxed(0.0, 64.0, 0.0, 0.5);
        let moved = boxed(8.0, 64.0, 0.0, 0.5);
        let mut grid = SeenGrid::new([old].into_iter());
        grid.update(0, moved);
        grid.assert_same_projection(&SeenGrid::new([moved].into_iter()));
    }

    #[test]
    fn epoch_moves_with_membership_and_reach_only() {
        let mut grid = SeenGrid::default();
        grid.rebuild(std::iter::empty());
        let empty = grid.epoch();
        assert!(empty > 0, "an empty rebuild still moves the epoch");
        grid.push(boxed(0.5, 64.0, 0.5, 0.6));
        let pushed = grid.epoch();
        assert!(pushed > empty);
        grid.update(0, boxed(0.9, 70.0, 0.9, 0.6));
        assert_eq!(grid.epoch(), pushed, "same column, same reach");
        grid.update(0, boxed(0.9, 64.0, 0.9, 1.5));
        let widened = grid.epoch();
        assert!(widened > pushed);
        grid.update(0, boxed(8.5, 64.0, 0.5, 0.6));
        assert!(grid.epoch() > widened);
    }

    #[test]
    fn push_and_remove_and_shift_match_a_rebuilt_grid() {
        let mut boxes = vec![
            boxed(0.5, 64.0, 0.5, 0.6),
            boxed(4.5, 64.0, 0.5, 0.6),
            boxed(0.8, 64.0, 0.8, 0.9),
            boxed(9.0, 64.0, 9.0, 0.6),
        ];
        let mut grid = SeenGrid::new(boxes[..2].iter().copied());
        for &b in &boxes[2..] {
            grid.push(b);
        }
        grid.assert_same_projection(&SeenGrid::new(boxes.iter().copied()));
        for i in [1, 0, 1] {
            boxes.remove(i);
            grid.remove_and_shift(i);
            grid.assert_same_projection(&SeenGrid::new(boxes.iter().copied()));
        }
        grid.remove_and_shift(5);
        grid.assert_same_projection(&SeenGrid::new(boxes.iter().copied()));
    }

    #[test]
    fn remove_and_shift_of_the_last_entry_matches_a_rebuilt_grid() {
        let mut boxes = vec![
            boxed(0.5, 64.0, 0.5, 0.6),
            boxed(0.8, 64.0, 0.8, 0.6),
            boxed(4.5, 64.0, 0.5, 0.9),
            boxed(0.9, 64.0, 0.9, 0.6),
        ];
        let mut grid = SeenGrid::new(boxes.iter().copied());
        while boxes.len() > 1 {
            boxes.pop();
            grid.remove_and_shift(boxes.len());
            grid.assert_same_projection(&SeenGrid::new(boxes.iter().copied()));
        }
    }

    #[test]
    fn push_then_remove_and_shift_keeps_the_entry_count() {
        let boxes = [boxed(0.5, 64.0, 0.5, 0.6), boxed(4.5, 64.0, 0.5, 0.6)];
        let mut plain = SeenGrid::new(boxes.iter().copied());
        let mut overridden = SeenGrid::new(boxes.iter().copied()).answering_as((0.0, 10));
        for grid in [&mut plain, &mut overridden] {
            let before = grid.bounds().1;
            grid.push(boxed(9.0, 64.0, 9.0, 0.6));
            assert_eq!(grid.bounds().1, before + 1);
            grid.remove_and_shift(2);
            assert_eq!(grid.bounds().1, before);
        }
    }

    #[test]
    fn projection_comparison_accepts_reach_retained_after_the_widest_box_goes() {
        let (wide, narrow) = (boxed(0.5, 64.0, 0.5, 2.0), boxed(8.5, 64.0, 0.5, 0.6));
        let mut grid = SeenGrid::new([wide, narrow].into_iter());
        grid.remove_and_shift(0);
        grid.assert_same_projection(&SeenGrid::new([narrow].into_iter()));
        let mut shrunk = SeenGrid::new([wide].into_iter());
        let smaller = boxed(0.5, 64.0, 0.5, 0.6);
        shrunk.update(0, smaller);
        shrunk.assert_same_projection(&SeenGrid::new([smaller].into_iter()));
    }

    #[test]
    #[should_panic(expected = "grid reach")]
    fn projection_comparison_detects_a_reach_below_the_snapshots() {
        let narrow = boxed(0.5, 64.0, 0.5, 0.6);
        let wide = boxed(0.5, 64.0, 0.5, 2.0);
        SeenGrid::new([narrow].into_iter())
            .assert_same_projection(&SeenGrid::new([wide].into_iter()));
    }

    #[test]
    fn an_emptied_column_leaves_the_map_and_its_vector_is_recycled() {
        let (a, b) = (boxed(0.5, 64.0, 0.5, 0.6), boxed(8.5, 64.0, 0.5, 0.6));
        let mut grid = SeenGrid::new([a, b].into_iter());
        assert_eq!((grid.cells.len(), grid.free_lists.len()), (2, 0));
        grid.update(0, b);
        assert_eq!((grid.cells.len(), grid.free_lists.len()), (1, 1));
        grid.update(0, a);
        assert_eq!((grid.cells.len(), grid.free_lists.len()), (2, 0));
        grid.remove_and_shift(1);
        assert_eq!((grid.cells.len(), grid.free_lists.len()), (1, 1));
        grid.remove_and_shift(0);
        assert_eq!((grid.cells.len(), grid.free_lists.len()), (0, 2));
    }

    #[test]
    fn candidates_hold_every_meeting_box_in_order() {
        // A small LCG keeps the test free of dependencies.
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        let mut next = |range: f64| {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            (seed >> 11) as f64 / (1u64 << 53) as f64 * range
        };
        let mut boxes: Vec<Aabb> = (0..300)
            .map(|_| {
                boxed(
                    next(64.0) - 32.0,
                    next(8.0),
                    next(64.0) - 32.0,
                    0.3 + next(1.2),
                )
            })
            .collect();
        let mut grid = SeenGrid::new(boxes.iter().copied());
        let mut out = Vec::new();
        let mut indexed = 0;
        for round in 0..2000 {
            // Move one box, sometimes far and wider, as mobs do between queries.
            let i = round % boxes.len();
            let w = if round % 97 == 0 { 3.9 } else { 0.6 };
            boxes[i] = boxed(next(80.0) - 40.0, next(8.0), next(80.0) - 40.0, w);
            grid.update(i, boxes[i]);
            let area = boxed(next(70.0) - 35.0, next(8.0), next(70.0) - 35.0, next(2.0));
            let expected: Vec<u32> = (0..boxes.len() as u32)
                .filter(|&j| boxes[j as usize].intersects(area))
                .collect();
            if grid.candidates(area, &mut out) {
                indexed += 1;
                assert!(out.windows(2).all(|p| p[0] < p[1]), "ascending, no repeats");
                let met: Vec<u32> = out
                    .iter()
                    .copied()
                    .filter(|&j| boxes[j as usize].intersects(area))
                    .collect();
                assert_eq!(met, expected);
            }
        }
        assert!(indexed > 1900, "the grid answered {indexed} of 2000");
    }

    #[test]
    fn unbounded_areas_fall_back_to_a_full_scan() {
        let grid = SeenGrid::new([boxed(0.0, 0.0, 0.0, 0.6)].into_iter());
        let mut out = Vec::new();
        let huge = Aabb::new(
            Vec3::new(f64::NEG_INFINITY, 0.0, 0.0),
            Vec3::new(f64::INFINITY, 1.0, 1.0),
        );
        assert!(!grid.candidates(huge, &mut out));
    }

    #[test]
    fn candidates_merges_multiple_cells_in_strict_order() {
        // Place boxes across 4 adjacent grid cells: (0, 0), (4, 0), (0, 4), (4, 4)
        // With interleaving snapshot indices to test 1, 2, 3, and 4-way merges.
        let boxes = vec![
            boxed(0.5, 64.0, 0.5, 0.6), // 0: cell (0, 0)
            boxed(4.5, 64.0, 0.5, 0.6), // 1: cell (1, 0)
            boxed(0.5, 64.0, 4.5, 0.6), // 2: cell (0, 1)
            boxed(4.5, 64.0, 4.5, 0.6), // 3: cell (1, 1)
            boxed(0.8, 64.0, 0.8, 0.6), // 4: cell (0, 0)
            boxed(4.8, 64.0, 0.8, 0.6), // 5: cell (1, 0)
            boxed(0.8, 64.0, 4.8, 0.6), // 6: cell (0, 1)
            boxed(4.8, 64.0, 4.8, 0.6), // 7: cell (1, 1)
        ];
        let grid = SeenGrid::new(boxes.into_iter());
        let mut out = Vec::new();

        // Query covering only cell (0, 0): indices 0, 4
        let q1 = boxed(0.1, 64.0, 0.1, 1.5);
        assert!(grid.candidates(q1, &mut out));
        assert_eq!(out, vec![0, 4]);

        // Query covering cells (0, 0) and (1, 0): indices 0, 1, 4, 5
        let q2 = Aabb::new(Vec3::new(0.0, 64.0, 0.0), Vec3::new(6.0, 66.0, 1.5));
        assert!(grid.candidates(q2, &mut out));
        assert_eq!(out, vec![0, 1, 4, 5]);

        // Query covering all 4 cells: indices 0..8 in order
        let q4 = Aabb::new(Vec3::new(0.0, 64.0, 0.0), Vec3::new(6.0, 66.0, 6.0));
        assert!(grid.candidates(q4, &mut out));
        assert_eq!(out, vec![0, 1, 2, 3, 4, 5, 6, 7]);
    }

    #[test]
    #[ignore]
    fn bench_dense_farm() {
        let n = 300;
        let mut seed = 0x1234_5678_9abc_def0_u64;
        let mut next = |range: f64| {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            (seed >> 11) as f64 / (1u64 << 53) as f64 * range
        };
        // 300 mobs in a 1.5 x 1.5 block pen around (3.5, 64.0, 3.5) crossing cell boundary at 4.0
        let mut boxes: Vec<Aabb> = (0..n)
            .map(|_| {
                let x = 3.5 + next(1.5);
                let z = 3.5 + next(1.5);
                boxed(x, 64.0, z, 0.6)
            })
            .collect();
        let mut grid = SeenGrid::new(boxes.iter().copied());
        let mut out = Vec::new();

        let t = std::time::Instant::now();
        let rounds = 100;
        let mut fallback_count = 0;
        let mut query_dur = std::time::Duration::ZERO;
        let mut update_dur = std::time::Duration::ZERO;
        for _ in 0..rounds {
            for i in 0..n {
                let area = boxes[i];
                let t0 = std::time::Instant::now();
                if !grid.candidates(area, &mut out) {
                    fallback_count += 1;
                    out.clear();
                    out.extend(0..n as u32);
                }
                query_dur += t0.elapsed();
                // small jitter
                let x = 3.5 + next(1.5);
                let z = 3.5 + next(1.5);
                boxes[i] = boxed(x, 64.0, z, 0.6);
                let t1 = std::time::Instant::now();
                grid.update(i, boxes[i]);
                update_dur += t1.elapsed();
            }
        }
        let elapsed = t.elapsed();
        println!(
            "{rounds} ticks of {n} mobs in 1.5x1.5 pen: {elapsed:?} (query: {:.3} ms, update: {:.3} ms, per tick: {:.3} ms, fallback: {fallback_count}/{})",
            query_dur.as_secs_f64() * 1e3 / rounds as f64,
            update_dur.as_secs_f64() * 1e3 / rounds as f64,
            elapsed.as_secs_f64() * 1e3 / rounds as f64,
            rounds * n
        );
    }

    /// A grid of part of a list's boxes that answers as the whole list's grid decides when to scan
    /// every entry and when to look in columns: the part meets its boxes as the whole would.
    #[test]
    fn a_part_answers_as_the_whole_list() {
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        let mut next = |range: f64| {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            (seed >> 11) as f64 / (1u64 << 53) as f64 * range
        };
        let boxes: Vec<Aabb> = (0..400)
            .map(|_| boxed(next(400.0) - 200.0, next(8.0), next(400.0) - 200.0, 0.6))
            .collect();
        let whole = SeenGrid::new(boxes.iter().copied());
        assert_eq!(SeenGrid::bounds_of(boxes.iter().copied()), whole.bounds());
        let part: Vec<usize> = (0..boxes.len()).step_by(4).collect();
        let grid = SeenGrid::new(part.iter().map(|&i| boxes[i])).answering_as(whole.bounds());
        let (mut a, mut b) = (Vec::new(), Vec::new());
        let mut scanned = 0;
        for _ in 0..500 {
            let side = next(100.0);
            let area = boxed(next(400.0) - 200.0, next(8.0), next(400.0) - 200.0, side);
            let indexed = whole.candidates(area, &mut a);
            assert_eq!(grid.candidates(area, &mut b), indexed, "{side} blocks");
            scanned += usize::from(!indexed);
            if indexed {
                let met = |out: &[u32]| -> Vec<usize> {
                    out.iter()
                        .map(|&j| part[j as usize])
                        .filter(|&i| boxes[i].intersects(area))
                        .collect()
                };
                let expected: Vec<usize> = a
                    .iter()
                    .map(|&j| j as usize)
                    .filter(|i| i % 4 == 0 && boxes[*i].intersects(area))
                    .collect();
                assert_eq!(met(&b), expected);
            }
        }
        assert!(scanned > 0 && scanned < 500, "{scanned} of 500 scanned");
    }

    #[test]
    fn rebuild_reuses_pooled_vectors_without_capacity_cap_and_matches_new() {
        // Put 80 boxes in one column (> 64) to prove pooled vectors are retained
        // without arbitrary capacity caps across rebuilds.
        let crowded: Vec<Aabb> = (0..80)
            .map(|i| boxed(0.5 + (i % 4) as f64 * 0.1, 64.0, 0.5, 0.6))
            .collect();
        let mut grid = SeenGrid::new(crowded.iter().copied()).answering_as((10.0, 500));
        let original_cap = grid.cells.values().next().unwrap().capacity();
        assert!(original_cap >= 80);

        // Rebuild into a different, smaller column: the drained vector is reused (a fresh one
        // for five boxes would be far smaller) and `answering_as` overrides are cleared to
        // match a fresh `SeenGrid::new`.
        let shifted: Vec<Aabb> = (0..5)
            .map(|i| boxed(40.5 + (i % 4) as f64 * 0.1, 64.0, 40.5, 0.8))
            .collect();
        grid.rebuild(shifted.iter().copied());
        let fresh = SeenGrid::new(shifted.iter().copied());
        assert_eq!(grid.bounds(), fresh.bounds());
        let reused_cap = grid.cells.values().next().unwrap().capacity();
        assert_eq!(reused_cap, original_cap);

        let mut got = Vec::new();
        let mut expected = Vec::new();
        for q in [
            boxed(0.0, 64.0, 0.0, 2.0),
            boxed(40.0, 64.0, 40.0, 2.0),
            boxed(39.0, 64.0, 39.0, 4.0),
        ] {
            assert_eq!(
                grid.candidates(q, &mut got),
                fresh.candidates(q, &mut expected)
            );
            assert_eq!(got, expected);
        }
    }
}
