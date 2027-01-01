//! The frozen server clock layout and the clock totals a loot roll reads (I-CLK.1).
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

const OVERWORLD_CLOCK: &str = "minecraft:overworld";
const END_CLOCK: &str = "minecraft:the_end";
static NEXT_LAYOUT_ID: AtomicU64 = AtomicU64::new(0);

/// A clock's slot in a `ClockLayout`; `NONE` is the defined "no clock" state.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ClockId(u32);

impl ClockId {
    pub const OVERWORLD: ClockId = ClockId(0);
    pub const END: ClockId = ClockId(1);
    /// A level whose dimension type declares no default clock.
    pub const NONE: ClockId = ClockId(u32::MAX);

    #[inline]
    pub const fn index(self) -> usize {
        self.0 as usize
    }

    fn at(index: usize) -> Self {
        Self(u32::try_from(index).expect("clock count fits u32"))
    }
}

/// The frozen clock names of one data generation, built once and shared by `Arc`.
#[derive(Debug)]
pub struct ClockLayout {
    names: Box<[Box<str>]>,
    by_name: Box<[(Box<str>, ClockId)]>,
    id: u64,
}

// The two builtin clocks keep it from ever being empty.
#[allow(clippy::len_without_is_empty)]
impl ClockLayout {
    /// OVERWORLD = 0 and END = 1 always; the remaining names sorted and deduplicated; a process-unique `id`.
    pub fn new(extra: impl IntoIterator<Item = Box<str>>) -> Arc<Self> {
        let mut rest: Vec<Box<str>> = extra
            .into_iter()
            .filter(|name| &**name != OVERWORLD_CLOCK && &**name != END_CLOCK)
            .collect();
        rest.sort();
        rest.dedup();
        let names: Box<[Box<str>]> = [OVERWORLD_CLOCK, END_CLOCK]
            .into_iter()
            .map(Box::<str>::from)
            .chain(rest)
            .collect();
        let mut by_name: Vec<(Box<str>, ClockId)> = names
            .iter()
            .enumerate()
            .map(|(index, name)| (name.clone(), ClockId::at(index)))
            .collect();
        by_name.sort();
        Arc::new(Self {
            names,
            by_name: by_name.into(),
            id: NEXT_LAYOUT_ID.fetch_add(1, Ordering::Relaxed),
        })
    }

    pub fn builtin() -> Arc<Self> {
        Self::new(std::iter::empty())
    }

    pub fn resolve(&self, name: &str) -> Option<ClockId> {
        let at = self
            .by_name
            .binary_search_by(|(known, _)| known.as_ref().cmp(name))
            .ok()?;
        Some(self.by_name[at].1)
    }

    /// Panics on an id that did not come from this layout.
    pub fn name(&self, id: ClockId) -> &str {
        &self.names[id.index()]
    }

    pub fn ids(&self) -> impl ExactSizeIterator<Item = ClockId> + '_ {
        (0..self.names.len()).map(ClockId::at)
    }

    pub fn len(&self) -> usize {
        self.names.len()
    }

    pub fn id(&self) -> u64 {
        self.id
    }
}

/// `totals` did not hold exactly one entry per layout clock.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClockValuesMismatch {
    pub layout: usize,
    pub totals: usize,
}

/// The clock totals a roll reads (K8): one `i64` per layout clock, borrowed through `LootLevelReads`.
#[derive(Clone, Debug)]
pub struct ClockValues {
    layout: Arc<ClockLayout>,
    totals: Arc<[i64]>,
}

impl ClockValues {
    pub fn new(layout: Arc<ClockLayout>, totals: Arc<[i64]>) -> Result<Self, ClockValuesMismatch> {
        if layout.len() != totals.len() {
            return Err(ClockValuesMismatch {
                layout: layout.len(),
                totals: totals.len(),
            });
        }
        Ok(Self { layout, totals })
    }

    /// `None` for `ClockId::NONE` or an id past this layout.
    pub fn total(&self, id: ClockId) -> Option<i64> {
        self.totals.get(id.index()).copied()
    }

    pub fn total_by_name(&self, name: &str) -> Option<i64> {
        self.total(self.layout.resolve(name)?)
    }
}
