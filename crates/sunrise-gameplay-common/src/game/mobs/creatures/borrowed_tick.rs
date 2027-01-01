//! Resumable borrowed mob-tick region; the caller owns final restoration.

/// How a resumed mob pass refreshed its projection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MobRefresh {
    Baseline,
    Full,
    Reused,
    Repaired,
}

#[cfg(feature = "test-support")]
mod projection_check {
    use sunrise_items::items::Items;
    use sunrise_level::fast_hash::FxHashMap;
    use sunrise_sim::mobs::{Mob, MobRides, MobSyncedRef, Seen, Species, seen_grid::SeenGrid};
    use sunrise_sim::store::base::EntityBase;

    pub struct MobProjection<'a> {
        pub rows: &'a [Seen],
        pub positions: &'a [Option<usize>],
        pub index: &'a FxHashMap<u32, u32>, // LOOKUP
        pub villagers: &'a [u32],
        pub solids: &'a [u32],
        pub grid: &'a SeenGrid,
    }

    impl MobProjection<'_> {
        #[inline(always)]
        pub fn assert_rebuilt(
            &self,
            before_rows: &[Seen],
            before_index: &FxHashMap<u32, u32>, // LOOKUP
            mobs: &[(&EntityBase, MobSyncedRef<'_>, &Mob)],
            keep: &[bool],
            rides: &dyn MobRides,
            player: Option<[i32; 4]>,
            items: &Items,
        ) {
            let mut rows = before_rows.to_vec();
            let mut index = before_index.clone();
            let mut positions = vec![None; rows.len()];
            for (position, (base, synced, mob)) in mobs.iter().enumerate() {
                let current = mob.seen(base, *synced, rides, player, items);
                let slot = *index.entry(base.id.get()).or_insert(rows.len() as u32) as usize;
                if slot == rows.len() {
                    rows.push(current);
                    positions.push(Some(position));
                } else {
                    rows[slot] = current;
                    positions[slot] = Some(position);
                }
            }
            let mut villagers = Vec::new();
            let mut solids = Vec::new();
            for (slot, (row, position)) in rows.iter_mut().zip(&positions).enumerate() {
                let present = position.is_some() && keep.get(slot).copied().unwrap_or(true);
                row.alive &= present;
                row.removed |= !present;
                if row.species == Species::Villager {
                    villagers.push(slot as u32);
                }
                if row.may_block_mobs() {
                    solids.push(slot as u32);
                }
            }
            self.assert_parts(&rows, &positions, &index, &villagers, &solids);
            self.grid
                .assert_same_projection(&SeenGrid::new(rows.iter().map(|row| row.bounds)));
        }

        #[inline(always)]
        fn assert_parts(
            &self,
            rows: &[Seen],
            positions: &[Option<usize>],
            index: &FxHashMap<u32, u32>, // LOOKUP
            villagers: &[u32],
            solids: &[u32],
        ) {
            assert_eq!(self.positions, positions);
            assert_eq!(self.index, index);
            assert_eq!(self.villagers, villagers);
            assert_eq!(self.solids, solids);
            assert_eq!(self.rows.len(), rows.len());
            for (actual, expected) in self.rows.iter().zip(rows) {
                actual.assert_same_projection(expected);
            }
        }
    }
}

#[cfg(feature = "test-support")]
pub use projection_check::MobProjection;
