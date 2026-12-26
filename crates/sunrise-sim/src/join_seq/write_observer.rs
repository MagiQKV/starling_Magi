use std::{
    cell::{Cell, RefCell},
    marker::PhantomData,
    rc::Rc,
};

use crate::fast_hash::FxHashSet;

use super::{ListStamp, ListWrite};

thread_local! {
    static ACTIVE_LIST: Cell<u64> = const { Cell::new(0) };
    static ACTIVE: RefCell<Option<Ledger>> = const { RefCell::new(None) };
}

struct Ledger {
    stamp: Option<ListStamp>,
    dirty: FxHashSet<usize>,
    unclassified: bool,
    last_index: Option<(usize, bool)>,
}

/// Track classified writes to one join list on the current thread.
pub struct WriteObserver {
    previous: Option<Ledger>,
    previous_list: u64,
    _thread: PhantomData<Rc<()>>,
}

impl WriteObserver {
    pub fn start(stamp: ListStamp) -> Self {
        Self {
            previous: ACTIVE.replace(Some(Ledger {
                stamp: Some(stamp),
                dirty: FxHashSet::default(),
                unclassified: false,
                last_index: None,
            })),
            previous_list: ACTIVE_LIST.replace(stamp.list),
            _thread: PhantomData,
        }
    }

    fn inspect<R>(&self, read: impl FnOnce(&mut Ledger) -> R) -> R {
        ACTIVE.with_borrow_mut(|active| read(active.as_mut().expect("active list observer")))
    }

    pub fn is_classified(&self, stamp: ListStamp) -> bool {
        self.inspect(|ledger| !ledger.unclassified && ledger.stamp == Some(stamp))
    }

    pub fn pause(&self, stamp: ListStamp) {
        ACTIVE_LIST.set(0);
        self.inspect(|ledger| {
            ledger.unclassified |= ledger.stamp.take() != Some(stamp);
            ledger.last_index = None;
        });
    }

    pub fn resume_after(&self, before: ListStamp, after: ListStamp, expected: u64) {
        self.inspect(|ledger| {
            ledger.unclassified |= after.writes_since(before) != Some(expected);
            ledger.stamp = Some(after);
        });
        ACTIVE_LIST.set(after.list);
    }

    pub fn reset(&self, stamp: ListStamp) {
        self.inspect(|ledger| {
            ledger.stamp = Some(stamp);
            ledger.dirty.clear();
            ledger.unclassified = false;
            ledger.last_index = None;
        });
        ACTIVE_LIST.set(stamp.list);
    }

    pub fn forget_unwritten_grant(&self, index: usize) {
        self.inspect(|ledger| {
            if ledger.last_index.take() == Some((index, true)) {
                ledger.dirty.remove(&index);
            }
        });
    }

    pub fn projected(&self, index: usize) {
        self.inspect(|ledger| {
            ledger.dirty.remove(&index);
            ledger.last_index = None;
        });
    }

    pub fn dirty_slots_match(&self, mut matches: impl FnMut(usize) -> bool) -> bool {
        self.inspect(|ledger| {
            ledger.dirty.is_empty() || ledger.dirty.iter().copied().all(&mut matches)
        })
    }

    pub fn dirty_slots(&self) -> Vec<usize> {
        let mut slots = self.inspect(|ledger| {
            if ledger.dirty.is_empty() {
                Vec::new()
            } else {
                ledger.dirty.iter().copied().collect::<Vec<_>>()
            }
        });
        slots.sort_unstable();
        slots
    }
}

impl Drop for WriteObserver {
    fn drop(&mut self) {
        let _ = ACTIVE.try_with(|active| drop(active.replace(self.previous.take())));
        let _ = ACTIVE_LIST.try_with(|active| active.set(self.previous_list));
    }
}

#[inline(always)]
pub(super) fn is_watched(stamp: ListStamp) -> bool {
    ACTIVE_LIST
        .try_with(|id| id.get() == stamp.list)
        .unwrap_or(false)
}

#[inline(always)]
pub(super) fn record(stamp: ListStamp, write: ListWrite<'_>) {
    if is_watched(stamp) {
        record_slow(stamp, write);
    }
}

#[cold]
#[inline(never)]
pub(super) fn record_slow(stamp: ListStamp, write: ListWrite<'_>) {
    let _ = ACTIVE.try_with(|active| {
        let Ok(mut active) = active.try_borrow_mut() else {
            return;
        };
        let Some(ledger) = active.as_mut() else {
            return;
        };
        let Some(delta) = ledger.stamp.and_then(|before| stamp.writes_since(before)) else {
            return;
        };
        ledger.stamp = Some(stamp);
        ledger.last_index = None;
        if delta != write.count() {
            ledger.unclassified = true;
        }
        if ledger.unclassified {
            return;
        }
        match write {
            ListWrite::Indexed([index]) => {
                let new = ledger.dirty.insert(*index);
                ledger.last_index = Some((*index, new));
            }
            ListWrite::Indexed(indices) => ledger.dirty.extend(indices.iter().copied()),
            ListWrite::Unclassified => ledger.unclassified = true,
            ListWrite::AllKeptRetain => {}
        }
    });
}
