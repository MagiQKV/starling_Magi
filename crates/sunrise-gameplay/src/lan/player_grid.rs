//! One level's players indexed for the mobs' player queries: the nearest player and identity lookups.
use smallvec::SmallVec;
use std::cell::Cell;
use sunrise_core::fast_hash::FxHashMap;
use sunrise_core::geometry::{Aabb, Axis, Vec3};
use sunrise_gameplay_common::lan::mob_players::GuestViews;
use sunrise_sim::mobs::PlayerView;

/// Rosters up to this long are answered by the scan.
const SHORT_ROSTER: usize = 8;
/// The side of a point and bounds cell, in blocks.
const CELL: f64 = 64.0;
/// Further out than any world border: such coordinates are answered by the scan.
const FAR: f64 = 1.0e9;
/// Ring cells probed per roster row before a query gives up for the scan.
const PROBES_PER_ROW: usize = 4;
/// Bounds over more cells than this are kept in the always-tested list.
const BOUNDS_CELLS: i64 = 16;

/// What the mob decisions read of one player.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlayerFacts {
    pub uuid: [i32; 4],
    pub alive: bool,
    pub creative: bool,
    pub spectator: bool,
    /// `isSleeping`, or a sleep timer still fading out after waking.
    pub asleep: bool,
}

impl PlayerFacts {
    #[inline]
    pub fn of(v: &PlayerView) -> Self {
        Self {
            uuid: v.uuid,
            alive: v.alive,
            creative: v.creative,
            spectator: v.spectator,
            asleep: v.sleeping || v.sleep_timer > 0,
        }
    }
    /// `TargetingConditions`: alive, neither creative nor spectator.
    #[inline]
    pub fn targetable(self) -> bool {
        self.alive && !self.creative && !self.spectator
    }
    /// Alive and not a spectator.
    #[inline]
    pub fn present(self) -> bool {
        self.alive && !self.spectator
    }
}

/// The players a nearest-player question admits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tier {
    /// [`PlayerFacts::targetable`].
    Targetable,
    /// [`PlayerFacts::present`].
    Present,
}

impl Tier {
    #[inline]
    pub fn admits(self, facts: PlayerFacts) -> bool {
        match self {
            Tier::Targetable => facts.targetable(),
            Tier::Present => facts.present(),
        }
    }
}

/// One player of the roster, at its original ordinal (the host first where present).
#[derive(Clone, Copy, Debug)]
pub struct GridRow {
    /// `None` for the host, else the guest's connection.
    pub conn: Option<u32>,
    pub position: Vec3,
    pub bounds: Aabb,
    pub facts: PlayerFacts,
}

impl GridRow {
    fn of(conn: Option<u32>, v: &PlayerView) -> Self {
        Self {
            conn,
            position: v.position,
            bounds: v.bounds,
            facts: PlayerFacts::of(v),
        }
    }
    fn same_bits(&self, other: &Self) -> bool {
        let point = |a: Vec3, b: Vec3| {
            a.components()
                .into_iter()
                .zip(b.components())
                .all(|(a, b)| a.to_bits() == b.to_bits())
        };
        let corners = |b: Aabb| {
            let at =
                |f: fn(Aabb, Axis) -> f64| Vec3::new(f(b, Axis::X), f(b, Axis::Y), f(b, Axis::Z));
            (at(Aabb::min), at(Aabb::max))
        };
        let (a0, a1) = corners(self.bounds);
        let (b0, b1) = corners(other.bounds);
        self.conn == other.conn
            && self.facts == other.facts
            && point(self.position, other.position)
            && point(a0, b0)
            && point(a1, b1)
    }
}

/// How the grid answered, for profiling.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GridCounters {
    /// Refreshes that rebuilt the index.
    pub rebuilds: u64,
    /// Refreshes that found the roster bit-identical and kept the index.
    pub reuses: u64,
    /// Nearest questions answered by the cell rings.
    pub ring_queries: u64,
    /// Cells looked at by those questions.
    pub cells_probed: u64,
    /// Nearest questions scanned because the roster is short.
    pub short_scans: u64,
    /// Nearest questions scanned for a nonfinite or out-of-domain position.
    pub domain_scans: u64,
    /// Nearest questions that probed too many empty rings and scanned.
    pub ring_scans: u64,
    /// Nearest questions answered at once because no player was in the tier.
    pub empty_tiers: u64,
}

/// A level's players for the mob queries: original-order roster, 64-block point and bounds cells, tier counts, lookups.
#[derive(Default)]
pub struct PlayerGrid {
    rows: Vec<GridRow>,
    staged: Vec<GridRow>,
    cells: FxHashMap<(i64, i64), Vec<u32>>,        // LOOKUP
    bounds_cells: FxHashMap<(i64, i64), Vec<u32>>, // LOOKUP
    wide: Vec<u32>,
    spare: Vec<Vec<u32>>,
    by_uuid: FxHashMap<[i32; 4], SmallVec<[u32; 1]>>, // LOOKUP
    by_conn: FxHashMap<u32, SmallVec<[u32; 1]>>,      // LOOKUP
    extent: (i64, i64, i64, i64),
    scan: bool,
    has_host: bool,
    targetable: u32,
    present: u32,
    revision: u64,
    counters: Cell<GridCounters>,
}

fn in_domain(p: Vec3) -> bool {
    p.x.abs() < FAR && p.y.abs() < FAR && p.z.abs() < FAR
}

fn cell_of(x: f64, z: f64) -> (i64, i64) {
    // A subnormal quotient can round to -0.0; the cell must still start at or below the coordinate.
    let axis = |v: f64| {
        let k = (v / CELL).floor();
        (if k * CELL > v { k - 1.0 } else { k }) as i64
    };
    (axis(x), axis(z))
}

/// The cells a box covers as (x0, z0, x1, z1), or `None` for a nonfinite, far or wide box.
fn bounds_span(b: Aabb) -> Option<(i64, i64, i64, i64)> {
    let (min, max) = (
        Vec3::new(b.min(Axis::X), 0.0, b.min(Axis::Z)),
        Vec3::new(b.max(Axis::X), 0.0, b.max(Axis::Z)),
    );
    if !(in_domain(min) && in_domain(max)) {
        return None;
    }
    let ((x0, z0), (x1, z1)) = (cell_of(min.x, min.z), cell_of(max.x, max.z));
    ((x1 - x0 + 1).max(0) * (z1 - z0 + 1).max(0) <= BOUNDS_CELLS).then_some((x0, z0, x1, z1))
}

fn bucket<'m>(
    map: &'m mut FxHashMap<(i64, i64), Vec<u32>>, // LOOKUP
    spare: &mut Vec<Vec<u32>>,
    key: (i64, i64),
) -> &'m mut Vec<u32> {
    map.entry(key)
        .or_insert_with(|| spare.pop().unwrap_or_default())
}

impl PlayerGrid {
    /// Takes this observation point's host then guests; false when bit-identical, keeping index and revision.
    pub fn refresh(&mut self, host: Option<&PlayerView>, guests: &GuestViews) -> bool {
        self.staged.clear();
        self.staged.extend(host.map(|v| GridRow::of(None, v)));
        self.staged
            .extend(guests.iter().map(|(conn, v)| GridRow::of(Some(*conn), v)));
        if self.revision != 0
            && self.rows.len() == self.staged.len()
            && self
                .rows
                .iter()
                .zip(&self.staged)
                .all(|(a, b)| a.same_bits(b))
        {
            self.count(|c| c.reuses += 1);
            return false;
        }
        std::mem::swap(&mut self.rows, &mut self.staged);
        self.index();
        self.revision += 1;
        self.count(|c| c.rebuilds += 1);
        true
    }

    fn index(&mut self) {
        let Self {
            rows,
            cells,
            bounds_cells,
            wide,
            spare,
            by_uuid,
            by_conn,
            extent,
            scan,
            has_host,
            targetable,
            present,
            ..
        } = self;
        // ORDER-FREE: every emptied bucket returns to the same pool.
        for (_, mut v) in cells.drain() {
            v.clear();
            spare.push(v);
        }
        // ORDER-FREE: every emptied bucket returns to the same pool.
        for (_, mut v) in bounds_cells.drain() {
            v.clear();
            spare.push(v);
        }
        wide.clear();
        by_uuid.clear();
        by_conn.clear();
        *has_host = rows.first().is_some_and(|r| r.conn.is_none());
        *scan = rows.len() <= SHORT_ROSTER;
        *extent = (i64::MAX, i64::MAX, i64::MIN, i64::MIN);
        (*targetable, *present) = (0, 0);
        for (i, row) in rows.iter().enumerate() {
            let i = i as u32;
            by_uuid.entry(row.facts.uuid).or_default().push(i);
            if let Some(conn) = row.conn {
                by_conn.entry(conn).or_default().push(i);
            }
            match bounds_span(row.bounds) {
                Some((x0, z0, x1, z1)) => {
                    for kx in x0..=x1 {
                        for kz in z0..=z1 {
                            bucket(bounds_cells, spare, (kx, kz)).push(i);
                        }
                    }
                }
                None => wide.push(i),
            }
            if !row.facts.present() {
                continue;
            }
            *present += 1;
            *targetable += u32::from(row.facts.targetable());
            if !in_domain(row.position) {
                *scan = true;
                continue;
            }
            let key = cell_of(row.position.x, row.position.z);
            bucket(cells, spare, key).push(i);
            *extent = (
                extent.0.min(key.0),
                extent.1.min(key.1),
                extent.2.max(key.0),
                extent.3.max(key.1),
            );
        }
    }

    fn count(&self, f: impl FnOnce(&mut GridCounters)) {
        let mut c = self.counters.get();
        f(&mut c);
        self.counters.set(c);
    }

    /// Bumped by every refresh that changed the roster; 0 before the first.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn counters(&self) -> GridCounters {
        self.counters.get()
    }

    /// The roster in original order.
    pub fn rows(&self) -> &[GridRow] {
        &self.rows
    }

    pub fn has_host(&self) -> bool {
        self.has_host
    }

    /// How many players the tier admits.
    pub fn count_in(&self, tier: Tier) -> u32 {
        match tier {
            Tier::Targetable => self.targetable,
            Tier::Present => self.present,
        }
    }

    /// The first player in original order with this UUID that passes `ok`.
    pub fn first_of(&self, uuid: [i32; 4], ok: impl Fn(PlayerFacts) -> bool) -> Option<&GridRow> {
        self.by_uuid
            .get(&uuid)?
            .iter()
            .map(|&i| &self.rows[i as usize])
            .find(|r| ok(r.facts))
    }

    /// Whether a guest on this connection passes `ok`.
    pub fn guest_where(&self, conn: u32, ok: impl Fn(PlayerFacts) -> bool) -> bool {
        self.by_conn
            .get(&conn)
            .is_some_and(|rows| rows.iter().any(|&i| ok(self.rows[i as usize].facts)))
    }

    /// `getNearestPlayer` (see `natural_spawning.rs`) over the tier: the first strictly nearer than every earlier one.
    pub fn nearest(&self, at: Vec3, tier: Tier) -> Option<&GridRow> {
        if self.count_in(tier) == 0 {
            self.count(|c| c.empty_tiers += 1);
            return None;
        }
        if self.scan || !in_domain(at) {
            let short = self.rows.len() <= SHORT_ROSTER;
            self.count(|c| {
                if short {
                    c.short_scans += 1;
                } else {
                    c.domain_scans += 1;
                }
            });
            return self.scan_nearest(at, tier);
        }
        let (qx, qz) = cell_of(at.x, at.z);
        let (x0, z0, x1, z1) = self.extent;
        let last = (qx - x0)
            .abs()
            .max((qx - x1).abs())
            .max((qz - z0).abs())
            .max((qz - z1).abs());
        let limit = self.rows.len() * PROBES_PER_ROW;
        let mut best: Option<(u32, f64)> = None;
        let mut probed = 0usize;
        for ring in 0..=last {
            let mut look = |kx: i64, kz: i64| {
                probed += 1;
                // ORDER-FREE: min by (distance, ordinal), a total key over finite distances.
                for &i in self.cells.get(&(kx, kz)).into_iter().flatten() {
                    let row = &self.rows[i as usize];
                    if !tier.admits(row.facts) {
                        continue;
                    }
                    let d = at.distance_squared(row.position);
                    if best.is_none_or(|(b, bd)| d < bd || d == bd && i < b) {
                        best = Some((i, d));
                    }
                }
            };
            if ring == 0 {
                look(qx, qz);
            } else {
                for k in -ring..=ring {
                    look(qx + k, qz - ring);
                    look(qx + k, qz + ring);
                }
                for k in 1 - ring..ring {
                    look(qx - ring, qz + k);
                    look(qx + ring, qz + k);
                }
            }
            // Unseen points are over `ring` cells off on one axis; a tie must still be searched.
            let unseen = ring as f64 * CELL;
            if best.is_some_and(|(_, d)| d < unseen * unseen) {
                break;
            }
            if probed > limit && ring < last {
                self.count(|c| c.ring_scans += 1);
                return self.scan_nearest(at, tier);
            }
        }
        self.count(|c| {
            c.ring_queries += 1;
            c.cells_probed += probed as u64;
        });
        best.map(|(i, _)| &self.rows[i as usize])
    }

    fn scan_nearest(&self, at: Vec3, tier: Tier) -> Option<&GridRow> {
        let mut best: Option<(&GridRow, f64)> = None;
        for row in self.rows.iter().filter(|r| tier.admits(r.facts)) {
            let d = at.distance_squared(row.position);
            if best.is_none_or(|(_, b)| d < b) {
                best = Some((row, d));
            }
        }
        best.map(|(row, _)| row)
    }

    /// The ordinals, ascending, whose bounds intersect `area` (`intersects` in `geometry/mod.rs`, strict).
    pub fn overlapping(&self, area: Aabb, out: &mut Vec<u32>) {
        out.clear();
        let Some((x0, z0, x1, z1)) = bounds_span(area) else {
            out.extend(
                (0..self.rows.len() as u32)
                    .filter(|&i| self.rows[i as usize].bounds.intersects(area)),
            );
            return;
        };
        out.extend_from_slice(&self.wide);
        for kx in x0..=x1 {
            for kz in z0..=z1 {
                if let Some(cell) = self.bounds_cells.get(&(kx, kz)) {
                    out.extend_from_slice(cell);
                }
            }
        }
        out.sort_unstable();
        out.dedup();
        out.retain(|&i| self.rows[i as usize].bounds.intersects(area));
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use sunrise_core::random::{LegacyRandom, RandomSource};

    pub(crate) fn view(position: Vec3, half: f64) -> PlayerView {
        PlayerView {
            position,
            bounds: Aabb::new(
                Vec3::new(position.x - half, position.y, position.z - half),
                Vec3::new(position.x + half, position.y + 1.8, position.z + half),
            ),
            eye: [position.x, position.y + 1.62, position.z],
            alive: true,
            invulnerable: false,
            creative: false,
            sneaking: false,
            swimming: false,
            look: [0.0; 3],
            main_hand: None,
            off_hand: None,
            head: None,
            chest: None,
            legs: None,
            feet: None,
            armor_cover: 0.0,
            invisible: false,
            spectator: false,
            gold_armor: false,
            hurt_by: None,
            last_hurt: None,
            velocity: Vec3::ZERO,
            yaw: 0.0,
            sprinting: false,
            riding: false,
            hero: false,
            effects: Vec::new(),
            uuid: [0; 4],
            remote: true,
            sleeping: false,
            sleep_timer: 0,
            passenger: false,
            riding_vehicle: None,
            vehicle: None,
        }
    }

    #[test]
    fn overlap_cells_find_exactly_the_intersecting_bounds() {
        let mut r = LegacyRandom::new(17);
        let mut grid = PlayerGrid::default();
        let mut out = Vec::new();
        for _ in 0..200 {
            let coord = |r: &mut LegacyRandom| (r.next_int_bound(9).unwrap() - 4) as f64 * 32.0;
            let guests: GuestViews = (0..r.next_int_bound(20).unwrap() as u32)
                .map(|conn| {
                    let at = Vec3::new(coord(&mut r), 64.0, coord(&mut r));
                    let half = [0.3, 40.0, 600.0, f64::NAN][r.next_int_bound(4).unwrap() as usize];
                    (conn, view(at, half))
                })
                .collect();
            grid.refresh(None, &guests);
            let c = Vec3::new(coord(&mut r), 64.5, coord(&mut r));
            let half = [0.5, 31.0, 64.0, 2000.0][r.next_int_bound(4).unwrap() as usize];
            let area = Aabb::new(
                Vec3::new(c.x - half, c.y - 1.0, c.z - half),
                Vec3::new(c.x + half, c.y + 1.0, c.z + half),
            );
            grid.overlapping(area, &mut out);
            let expected: Vec<u32> = (0..guests.len() as u32)
                .filter(|&i| guests[i as usize].1.bounds.intersects(area))
                .collect();
            assert_eq!(out, expected);
        }
    }
}
