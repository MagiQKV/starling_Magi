use super::{Aabb, ItemEntity, ItemStack, Vec3};

/// Dropped items by block cell, for `ItemEntity.mergeWithNeighbours`'s
/// search around an item. Holds indexes into the tick's item list.
#[derive(Default)]
pub struct ItemCells {
    // LOOKUP: read by cell key, never in map order
    cells: crate::fast_hash::FxHashMap<(i32, i32, i32), Vec<u32>>,
    free_lists: Vec<Vec<u32>>,
    vacated: Vec<(i32, i32, i32)>,
    near: Vec<u32>,
}
impl ItemCells {
    pub fn new(positions: &[Vec3]) -> Self {
        let mut cells = Self::default();
        cells.rebuild(positions);
        cells
    }
    /// Refill the grid from `positions`, keeping occupied cell buffers and pooling vacated ones.
    pub fn rebuild(&mut self, positions: &[Vec3]) {
        // ORDER-FREE: clears every list, independent of visiting order
        for list in self.cells.values_mut() {
            list.clear();
        }
        for (i, &at) in positions.iter().enumerate() {
            self.add(i, at);
        }
        self.recycle_empty();
    }
    /// Refill the grid from live (non-`removed`) entries of `positions`, pooling vacated buffers.
    pub fn rebuild_live(&mut self, positions: &[Vec3], removed: &[bool]) {
        // ORDER-FREE: clears every list, independent of visiting order
        for list in self.cells.values_mut() {
            list.clear();
        }
        for (i, &at) in positions.iter().enumerate() {
            if !removed[i] {
                self.add(i, at);
            }
        }
        self.recycle_empty();
    }
    fn recycle_empty(&mut self) {
        self.vacated.clear();
        // ORDER-FREE: only the pooling order of empty buffers changes, never item order
        for (&key, list) in &self.cells {
            if list.is_empty() {
                self.vacated.push(key);
            }
        }
        for key in self.vacated.drain(..) {
            if let Some(list) = self.cells.remove(&key) {
                self.free_lists.push(list);
            }
        }
    }
    fn cell(p: Vec3) -> (i32, i32, i32) {
        (p.x.floor() as i32, p.y.floor() as i32, p.z.floor() as i32)
    }
    fn add(&mut self, i: usize, at: Vec3) {
        let free = &mut self.free_lists;
        self.cells
            .entry(Self::cell(at))
            .or_insert_with(|| free.pop().unwrap_or_default())
            .push(i as u32);
    }
    pub fn remove(&mut self, i: usize, at: Vec3) {
        if let Some(list) = self.cells.get_mut(&Self::cell(at)) {
            list.retain(|&j| j as usize != i);
        }
    }
    pub fn moved(&mut self, i: usize, from: Vec3, to: Vec3) {
        if Self::cell(from) != Self::cell(to) {
            self.remove(i, from);
            self.add(i, to);
        }
    }
    /// The items whose cells could hold a box meeting `area`, in the order
    /// they were added (vanilla lists a section's entities in the order they
    /// entered it).
    fn near(&self, area: Aabb, out: &mut Vec<u32>) {
        out.clear();
        // An item's box reaches 0.125 sideways and 0.25 up from its position.
        let (min, max) = (area.min_position(), area.max_position());
        let (lo, hi) = (
            Self::cell(Vec3::new(min.x - 0.125, min.y - 0.25, min.z - 0.125)),
            Self::cell(Vec3::new(max.x + 0.125, max.y, max.z + 0.125)),
        );
        for x in lo.0..=hi.0 {
            for y in lo.1..=hi.1 {
                for z in lo.2..=hi.2 {
                    if let Some(list) = self.cells.get(&(x, y, z)) {
                        out.extend_from_slice(list);
                    }
                }
            }
        }
        out.sort_unstable();
    }
}
/// `ItemEntity.mergeWithNeighbours` for `items[i]`. When `age_is_ticked`, it
/// has just moved in its tick (its `age` already counts this tick; vanilla's
/// doesn't yet). Teleport arrivals have not ticked. Each
/// mergeable item whose box meets this one's grown by 0.5 sideways takes this
/// stack or gives it its own, the smaller into the larger
/// (`ItemEntity.tryToMerge`), until this item is used up. An emptied item is
/// marked in `removed`. Whether any two stacks merged.
pub fn merge_with_neighbours<I>(
    items: &mut I,
    positions: &[Vec3],
    removed: &mut [bool],
    cells: &mut ItemCells,
    i: usize,
    age_is_ticked: bool,
    max_stack: &dyn Fn(&ItemStack) -> u32,
) -> bool
where
    I: AsRef<[ItemEntity]> + std::ops::IndexMut<usize, Output = ItemEntity> + ?Sized,
{
    merge_with_neighbours_recording(
        items,
        positions,
        removed,
        cells,
        i,
        age_is_ticked,
        max_stack,
        &mut |_| {},
    )
}

/// [`merge_with_neighbours`], also calling `on_removed` with each emptied item's index.
pub fn merge_with_neighbours_recording<I>(
    items: &mut I,
    positions: &[Vec3],
    removed: &mut [bool],
    cells: &mut ItemCells,
    i: usize,
    age_is_ticked: bool,
    max_stack: &dyn Fn(&ItemStack) -> u32,
    on_removed: &mut dyn FnMut(usize),
) -> bool
where
    I: AsRef<[ItemEntity]> + std::ops::IndexMut<usize, Output = ItemEntity> + ?Sized,
{
    let age = |items: &[ItemEntity], j: usize| {
        if age_is_ticked && j == i && items[j].age != i16::MIN as i32 {
            items[j].age.wrapping_sub(1)
        } else {
            items[j].age
        }
    };
    if removed[i] || !items[i].mergeable(age(items.as_ref(), i), max_stack(&items[i].stack)) {
        return false;
    }
    let mut merged = false;
    let area = items[i]
        .bounds_at(positions[i])
        .inflate(Vec3::new(0.5, 0.0, 0.5));
    let mut near = std::mem::take(&mut cells.near);
    cells.near(area, &mut near);
    for &j in &near {
        let j = j as usize;
        if j == i
            || removed[j]
            || !items[j].bounds_at(positions[j]).intersects(area)
            || !items[j].mergeable(age(items.as_ref(), j), max_stack(&items[j].stack))
        {
            continue;
        }
        // ItemEntity.areMergable: both fit one stack of the same item and components.
        let (this, other) = (&items[i].stack, &items[j].stack);
        if items[i].target != items[j].target
            || this.count + other.count > max_stack(other)
            || !this.same_item_same_components(other)
        {
            continue;
        }
        let (to, from) = if other.count < this.count {
            (i, j)
        } else {
            (j, i)
        };
        merged = true;
        // ItemEntity.merge(toStack, fromStack, 64).
        // A component limit above 64 permits an overstacked target. Vanilla's
        // signed room then moves the excess back into the source stack.
        let room =
            i64::from(max_stack(&items[to].stack).min(64)) - i64::from(items[to].stack.count);
        let moved = room.min(i64::from(items[from].stack.count));
        items[to].stack.count = (i64::from(items[to].stack.count) + moved) as u32;
        items[from].stack.count = (i64::from(items[from].stack.count) - moved) as u32;
        let (delay, from_age, to_age) = (
            items[from].pickup_delay,
            age(items.as_ref(), from),
            age(items.as_ref(), to),
        );
        let to_item = &mut items[to];
        to_item.pickup_delay = to_item.pickup_delay.max(delay);
        // Only the tick caller has already counted this item's next age increment.
        to_item.age = to_age
            .min(from_age)
            .wrapping_add(i32::from(age_is_ticked && to == i));
        if items[from].stack.count == 0 {
            removed[from] = true;
            cells.remove(from, positions[from]);
            on_removed(from);
        }
        if removed[i] {
            break;
        }
    }
    cells.near = near;
    merged
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(count: u32) -> ItemEntity {
        let mut item = ItemEntity::new(
            ItemStack::new("minecraft:cobblestone", count),
            Vec3::ZERO,
            0.0,
        );
        item.ground.on_ground = true;
        item
    }

    fn assert_same_cells(got: &ItemCells, expected: &ItemCells) {
        assert_eq!(got.cells.len(), expected.cells.len(), "cell count");
        for (cell, expected_slots) in &expected.cells {
            assert_eq!(got.cells.get(cell), Some(expected_slots), "cell {cell:?}");
        }
    }

    #[test]
    fn rebuild_matches_new_across_arbitrary_moves_and_merges() {
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        let mut next = |lo: f64, hi: f64| {
            seed = seed
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            let unit = (seed >> 11) as f64 / (1u64 << 53) as f64;
            lo + unit * (hi - lo)
        };
        let items: Vec<ItemEntity> = (0..64).map(|_| item(1)).collect();
        let mut positions: Vec<Vec3> = (0..64)
            .map(|_| Vec3::new(next(-10.0, 10.0), next(62.0, 66.0), next(-10.0, 10.0)))
            .collect();
        let mut pooled = ItemCells::default();
        for round in 0..30 {
            for at in positions.iter_mut().step_by(3) {
                *at = Vec3::new(next(-10.0, 10.0), next(62.0, 66.0), next(-10.0, 10.0));
            }
            pooled.rebuild(&positions);
            let fresh = ItemCells::new(&positions);
            assert_same_cells(&pooled, &fresh);

            let mut a = items.clone();
            let mut b = items.clone();
            let mut rem_a = vec![false; a.len()];
            let mut rem_b = vec![false; b.len()];
            let mut fresh_merge = ItemCells::new(&positions);
            let max_stack = |_: &ItemStack| 64;
            let idx = round % items.len();
            assert_eq!(
                merge_with_neighbours(
                    &mut a,
                    &positions,
                    &mut rem_a,
                    &mut pooled,
                    idx,
                    false,
                    &max_stack
                ),
                merge_with_neighbours(
                    &mut b,
                    &positions,
                    &mut rem_b,
                    &mut fresh_merge,
                    idx,
                    false,
                    &max_stack
                ),
                "round {round}"
            );
            assert_eq!(rem_a, rem_b);
            let counts_a: Vec<u32> = a.iter().map(|e| e.stack.count).collect();
            let counts_b: Vec<u32> = b.iter().map(|e| e.stack.count).collect();
            assert_eq!(counts_a, counts_b);
        }
    }

    #[test]
    fn warmed_rebuild_and_rebuild_live_do_not_allocate_with_unequal_cells() {
        let mut positions: Vec<Vec3> = (0..200).map(|_| Vec3::new(1.5, 64.0, 1.5)).collect();
        positions.push(Vec3::new(20.5, 64.0, 20.5));
        let mut removed = vec![false; positions.len()];
        let mut cells = ItemCells::default();

        // Warm up occupied-cell capacity, free_lists, and vacated scratch.
        cells.rebuild(&positions);
        positions[200] = Vec3::new(40.5, 64.0, 40.5);
        cells.rebuild(&positions);
        positions[200] = Vec3::new(20.5, 64.0, 20.5);
        cells.rebuild(&positions);
        let pile_cap = cells.cells.get(&(1, 64, 1)).unwrap().capacity();
        assert!(pile_cap >= 200);

        positions[200] = Vec3::new(40.5, 64.0, 40.5);
        let ((), rebuild_counts) = sunrise_threads::allocation_probe::measure(|| {
            cells.rebuild(&positions);
        });
        assert_eq!(
            rebuild_counts.calls, 0,
            "steady-state ItemCells::rebuild allocated: {rebuild_counts:?}"
        );
        assert_eq!(cells.cells.get(&(1, 64, 1)).unwrap().capacity(), pile_cap);
        assert_same_cells(&cells, &ItemCells::new(&positions));

        removed[200] = true;
        let ((), live_counts) = sunrise_threads::allocation_probe::measure(|| {
            cells.rebuild_live(&positions, &removed);
        });
        assert_eq!(
            live_counts.calls, 0,
            "steady-state ItemCells::rebuild_live allocated: {live_counts:?}"
        );
        assert!(!cells.cells.contains_key(&(40, 64, 40)));
        assert!(!cells.free_lists.is_empty());
    }
}
