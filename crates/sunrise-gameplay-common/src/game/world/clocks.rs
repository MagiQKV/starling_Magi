//! World clocks shared by server and client.
use std::sync::Arc;
use sunrise_gameplay_common::world_clock::WorldClock;
pub use sunrise_world::clock_layout::{ClockId, ClockLayout, ClockValues, ClockValuesMismatch};

/// The Overworld's total in a world that has never saved one.
const FRESH_OVERWORLD_TOTAL: i64 = 1000;

/// A clock the layout does not name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UnknownClock;

impl std::fmt::Display for UnknownClock {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("unknown world clock")
    }
}

impl std::error::Error for UnknownClock {}

/// A `world_clocks.dat` entry the layout does not name, kept verbatim so a save writes it back unchanged.
#[derive(Clone, Debug)]
pub struct SavedClock(pub sunrise_core::nbt::Tag);

/// `ServerClockManager`: one total and state per clock of a frozen layout; no clock is "active".
#[derive(Clone, Debug)]
pub struct WorldClocks {
    layout: Arc<ClockLayout>,
    totals: Arc<[i64]>,
    states: Vec<WorldClock>,
    epoch: u64,
    changes: u64,
    unknown_saved: Vec<(Box<str>, SavedClock)>,
}

impl Default for WorldClocks {
    fn default() -> Self {
        Self::new(ClockLayout::builtin())
    }
}

impl WorldClocks {
    pub fn new(layout: Arc<ClockLayout>) -> Self {
        let mut totals = vec![0; layout.len()];
        totals[ClockId::OVERWORLD.index()] = FRESH_OVERWORLD_TOTAL;
        let totals = Arc::from(totals);
        let states = vec![WorldClock::default(); layout.len()];
        Self {
            layout,
            totals,
            states,
            epoch: 0,
            changes: 0,
            unknown_saved: Vec::new(),
        }
    }

    /// Unique access to the totals; copies only while a `loot_values` snapshot still shares the buffer.
    fn totals_slice_mut(totals: &mut Arc<[i64]>) -> &mut [i64] {
        if Arc::get_mut(totals).is_none() {
            *totals = Arc::from(totals.as_ref());
        }
        Arc::get_mut(totals).expect("unique totals buffer")
    }

    fn debug_assert_invariants(&self) {
        debug_assert_eq!(self.totals.len(), self.layout.len());
        debug_assert_eq!(self.states.len(), self.layout.len());
    }

    #[inline]
    pub fn resolve(&self, name: &str) -> Option<ClockId> {
        self.layout.resolve(name)
    }

    #[inline]
    pub fn name(&self, id: ClockId) -> &str {
        self.layout.name(id)
    }

    #[inline(always)]
    pub fn total(&self, id: ClockId) -> i64 {
        self.totals.get(id.index()).map_or(0, |total| *total)
    }

    #[inline]
    pub fn total_by_name(&self, name: &str) -> Option<i64> {
        self.resolve(name).map(|id| self.total(id))
    }

    /// `setTotalTicks`/`addTicks` total write; callers reset `state_mut(id).partial` for `time set` only.
    pub fn set_total(&mut self, id: ClockId, total: i64) {
        if id.index() >= self.totals.len() {
            return;
        }
        Self::totals_slice_mut(&mut self.totals)[id.index()] = total;
        self.epoch = self.epoch.wrapping_add(1);
        self.changes = self.changes.wrapping_add(1);
        self.debug_assert_invariants();
    }

    #[inline]
    pub fn state(&self, id: ClockId) -> &WorldClock {
        &self.states[id.index()]
    }

    pub fn state_mut(&mut self, id: ClockId) -> &mut WorldClock {
        self.epoch = self.epoch.wrapping_add(1);
        self.changes = self.changes.wrapping_add(1);
        &mut self.states[id.index()]
    }

    /// The level's clock for a dimension type's `default_clock` (None -> OVERWORLD); a name the layout lacks is refused.
    pub fn clock_for(&self, default: Option<&str>) -> Result<ClockId, UnknownClock> {
        match default {
            Some(name) if !name.is_empty() => self.resolve(name).ok_or(UnknownClock),
            _ => Ok(ClockId::OVERWORLD),
        }
    }

    /// `ServerClockManager.tick`: every unpaused clock advances by its rate; allocates nothing.
    pub fn advance(&mut self) {
        if self.states.iter().all(|state| state.paused) {
            return;
        }
        let mut changed = false;
        for (total, state) in Self::totals_slice_mut(&mut self.totals)
            .iter_mut()
            .zip(&mut self.states)
        {
            if state.paused {
                continue;
            }
            state.partial += state.rate;
            let whole = state.partial.floor();
            state.partial -= whole;
            *total += whole as i64;
            changed = true;
        }
        if changed {
            self.epoch = self.epoch.wrapping_add(1);
        }
        self.debug_assert_invariants();
    }

    /// Layout order, for save and hub sync.
    pub fn iter(&self) -> impl ExactSizeIterator<Item = (ClockId, &str, i64, &WorldClock)> + '_ {
        self.layout.ids().map(|id| {
            (
                id,
                self.layout.name(id),
                self.totals[id.index()],
                &self.states[id.index()],
            )
        })
    }

    /// Bumped by every write, `advance` included.
    #[inline]
    pub fn epoch(&self) -> u64 {
        self.epoch
    }

    /// Bumped by `set_total` and `state_mut` only: the modifications a client must be told of.
    #[inline]
    pub fn changes(&self) -> u64 {
        self.changes
    }

    #[inline]
    pub fn layout(&self) -> &Arc<ClockLayout> {
        &self.layout
    }

    #[inline]
    pub fn layout_id(&self) -> u64 {
        self.layout.id()
    }

    /// Keeps a saved clock the layout does not name, to be written back unchanged.
    pub fn keep_unknown_saved(&mut self, name: Box<str>, saved: SavedClock) {
        self.unknown_saved.push((name, saved));
    }

    pub fn unknown_saved(&self) -> &[(Box<str>, SavedClock)] {
        &self.unknown_saved
    }

    /// The canonical totals a loot roll reads (I-CLK.1), one per layout clock; shares the buffer, allocates nothing.
    pub fn loot_values(&self) -> ClockValues {
        ClockValues::new(Arc::clone(&self.layout), Arc::clone(&self.totals))
            .expect("one total per layout clock")
    }
}

impl crate::game::CommonGame<'_> {
    #[inline]
    pub fn day_time(&self, lv: &crate::game::CommonLevel) -> i64 {
        self.ui.clocks.total(lv.clock())
    }

    #[inline]
    pub fn set_day_time(&mut self, lv: &crate::game::CommonLevel, total: i64) {
        self.ui.clocks.set_total(lv.clock(), total);
    }

    /// A world's frozen layout: builtin, `registry`'s admitted clocks, mod declarations and every dimension's default clock.
    pub fn frozen_clock_layout(
        &self,
        registry: impl IntoIterator<Item = Box<str>>,
    ) -> Arc<ClockLayout> {
        let declared = mod_api::__private::world_clock_declarations();
        let defaults = crate::game::Dim::all().into_iter().filter_map(|dim| {
            self.dimension_type_of(dim)
                .default_clock
                .as_deref()
                .map(Box::<str>::from)
        });
        ClockLayout::new(
            registry
                .into_iter()
                .chain(declared.into_iter().map(String::into_boxed_str))
                .chain(defaults)
                .filter(|name| !name.is_empty()),
        )
    }
}

/// Whether two layouts name the same clocks in the same order.
pub fn same_clock_names(a: &ClockLayout, b: &ClockLayout) -> bool {
    a.len() == b.len() && a.ids().all(|id| a.name(id) == b.name(id))
}

pub trait ClocksGameExt1<'__sg>: crate::game::SideGame<'__sg> {
    fn sync_hub_clocks(&mut self, lp: &mut crate::game::Turn<Self::TurnSide>) {
        self.side_sync_hub_clocks(lp);
    }
}
impl<'__sg, G: crate::game::SideGame<'__sg>> ClocksGameExt1<'__sg> for G {}

use crate::game::side_ops::presentation::PresentationSideGameExt as _;

#[cfg(test)]
mod tests {
    use super::*;
    use sunrise_gameplay_common::world_clock::{END_CLOCK, OVERWORLD_CLOCK};

    fn demo(names: &[&str]) -> WorldClocks {
        WorldClocks::new(ClockLayout::new(names.iter().map(|n| Box::<str>::from(*n))))
    }

    #[test]
    fn default_has_builtin_slots_and_totals() {
        let clocks = WorldClocks::default();
        assert_eq!(clocks.resolve(OVERWORLD_CLOCK), Some(ClockId::OVERWORLD));
        assert_eq!(clocks.resolve(END_CLOCK), Some(ClockId::END));
        assert_eq!(clocks.name(ClockId::OVERWORLD), OVERWORLD_CLOCK);
        assert_eq!(clocks.name(ClockId::END), END_CLOCK);
        assert_eq!(clocks.total(ClockId::OVERWORLD), 1000);
        assert_eq!(clocks.total(ClockId::END), 0);
        assert_eq!(clocks.total_by_name(OVERWORLD_CLOCK), Some(1000));
        assert_eq!(clocks.total_by_name(END_CLOCK), Some(0));
        assert_eq!(clocks.total_by_name("demo:missing"), None);
    }

    #[test]
    fn clock_for_resolves_a_frozen_layout_and_refuses_unknown_names() {
        let clocks = demo(&["demo:zeta", "demo:alpha", OVERWORLD_CLOCK]);
        let layout = clocks.layout().id();
        assert_eq!(clocks.clock_for(None), Ok(ClockId::OVERWORLD));
        assert_eq!(clocks.clock_for(Some(END_CLOCK)), Ok(ClockId::END));
        assert!(clocks.clock_for(Some("demo:alpha")).is_ok());
        assert_eq!(clocks.clock_for(Some("demo:mid")), Err(UnknownClock));
        assert_eq!(clocks.layout_id(), layout);
        let names: Vec<&str> = clocks.iter().map(|(_, name, _, _)| name).collect();
        assert_eq!(
            names,
            vec![OVERWORLD_CLOCK, END_CLOCK, "demo:alpha", "demo:zeta"]
        );
    }

    #[test]
    fn loot_values_share_the_layout_and_read_canonical_totals() {
        let mut clocks = demo(&["demo:moon"]);
        let moon = clocks.resolve("demo:moon").unwrap();
        clocks.set_total(moon, 77);
        let values = clocks.loot_values();
        assert_eq!(values.total_by_name("demo:moon"), Some(77));
        assert_eq!(values.total_by_name(OVERWORLD_CLOCK), Some(1000));
        assert_eq!(clocks.loot_values().total(moon), Some(77));
    }

    #[test]
    fn loot_values_track_writes_and_held_snapshots_stay_immutable() {
        let mut clocks = demo(&["demo:moon"]);
        let moon = clocks.resolve("demo:moon").unwrap();
        let before = clocks.loot_values();
        clocks.set_total(moon, 9);
        assert_eq!(before.total(moon), Some(0));
        assert_eq!(clocks.loot_values().total(moon), Some(9));
        let held = clocks.loot_values();
        clocks.advance();
        assert_eq!(held.total(ClockId::OVERWORLD), Some(1000));
        assert_eq!(held.total(moon), Some(9));
        assert_eq!(clocks.loot_values().total(ClockId::OVERWORLD), Some(1001));
        assert_eq!(clocks.loot_values().total(moon), Some(10));
        clocks.set_total(ClockId::END, 4);
        assert_eq!(held.total(ClockId::END), Some(0));
        assert_eq!(clocks.loot_values().total(ClockId::END), Some(4));
    }

    #[test]
    fn only_modifications_count_as_changes() {
        let mut clocks = WorldClocks::default();
        clocks.advance();
        assert_eq!(clocks.changes(), 0);
        clocks.set_total(ClockId::END, 5);
        clocks.state_mut(ClockId::END).paused = true;
        assert_eq!(clocks.changes(), 2);
    }

    #[test]
    fn advance_ticks_unpaused_slots_and_skips_paused() {
        let mut clocks = demo(&["demo:half"]);
        let custom = clocks.resolve("demo:half").unwrap();
        clocks.state_mut(custom).rate = 0.5;
        clocks.state_mut(ClockId::END).paused = true;
        clocks.advance();
        assert_eq!(clocks.total(ClockId::OVERWORLD), 1001);
        assert_eq!(clocks.total(ClockId::END), 0);
        assert_eq!(clocks.total(custom), 0);
        assert_eq!(clocks.state(custom).partial.to_bits(), 0.5_f32.to_bits());
        clocks.advance();
        assert_eq!(clocks.total(ClockId::OVERWORLD), 1002);
        assert_eq!(clocks.total(ClockId::END), 0);
        assert_eq!(clocks.total(custom), 1);
        assert_eq!(clocks.state(custom).partial.to_bits(), 0.0_f32.to_bits());
    }
}
