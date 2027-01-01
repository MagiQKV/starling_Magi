use std::{
    fmt,
    sync::atomic::{AtomicU16, Ordering},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BarrierActive {
    pub walks: u16,
    pub journals: u16,
}

impl fmt::Display for BarrierActive {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "compaction blocked by store barrier (walks={}, journals={})",
            self.walks, self.journals
        )
    }
}

impl std::error::Error for BarrierActive {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BarrierKind {
    Walk,
    Journal,
}

#[derive(Debug, Default)]
pub struct StoreBarrier {
    walks: AtomicU16,
    journals: AtomicU16,
}

impl StoreBarrier {
    pub const fn new() -> Self {
        Self {
            walks: AtomicU16::new(0),
            journals: AtomicU16::new(0),
        }
    }

    #[inline]
    pub fn walks(&self) -> u16 {
        self.walks.load(Ordering::Relaxed)
    }

    #[inline]
    pub fn journals(&self) -> u16 {
        self.journals.load(Ordering::Relaxed)
    }

    #[inline]
    pub fn can_compact(&self) -> bool {
        self.walks() == 0 && self.journals() == 0
    }

    #[inline]
    pub fn check_compact(&self) -> Result<(), BarrierActive> {
        let walks = self.walks();
        let journals = self.journals();
        if walks == 0 && journals == 0 {
            Ok(())
        } else {
            Err(BarrierActive { walks, journals })
        }
    }

    #[inline]
    pub fn acquire_walk(&self) {
        let prev = self.walks.fetch_add(1, Ordering::Relaxed);
        assert!(prev < u16::MAX, "StoreBarrier walk count overflow");
    }

    #[inline]
    pub fn release_walk(&self) {
        let prev = self.walks.fetch_sub(1, Ordering::Relaxed);
        assert!(prev > 0, "StoreBarrier walk count underflow");
    }

    #[inline]
    pub fn acquire_journal(&self) {
        let prev = self.journals.fetch_add(1, Ordering::Relaxed);
        assert!(prev < u16::MAX, "StoreBarrier journal count overflow");
    }

    #[inline]
    pub fn release_journal(&self) {
        let prev = self.journals.fetch_sub(1, Ordering::Relaxed);
        assert!(prev > 0, "StoreBarrier journal count underflow");
    }

    #[inline]
    pub fn hold_walk(&self) -> BarrierGuard<'_> {
        self.acquire_walk();
        BarrierGuard {
            barrier: self,
            kind: BarrierKind::Walk,
        }
    }

    #[inline]
    pub fn hold_journal(&self) -> BarrierGuard<'_> {
        self.acquire_journal();
        BarrierGuard {
            barrier: self,
            kind: BarrierKind::Journal,
        }
    }
}

#[derive(Debug)]
pub struct BarrierGuard<'a> {
    barrier: &'a StoreBarrier,
    kind: BarrierKind,
}

impl BarrierGuard<'_> {
    #[inline]
    pub const fn kind(&self) -> BarrierKind {
        self.kind
    }
}

impl Drop for BarrierGuard<'_> {
    fn drop(&mut self) {
        match self.kind {
            BarrierKind::Walk => self.barrier.release_walk(),
            BarrierKind::Journal => self.barrier.release_journal(),
        }
    }
}
