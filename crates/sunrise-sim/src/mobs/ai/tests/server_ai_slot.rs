use super::*;
use std::cell::Cell;

pub(super) type Copy = fn(
    &mut Mob,
    &MobWorld<'_>,
    &mut DamageLevel<'_>,
    &mut Vec<MobEvent>,
    bool,
) -> ControlFlow<AiPause>;

std::thread_local! {
    static SLOT: Cell<Option<Copy>> = const { Cell::new(None) };
}

pub(super) fn installed() -> Option<Copy> {
    SLOT.get()
}

/// Run `f` with `copy` installed in the slot on this thread.
pub(super) fn with_copy<R>(copy: Copy, f: impl FnOnce() -> R) -> R {
    struct Restore;
    impl Drop for Restore {
        fn drop(&mut self) {
            SLOT.set(None);
        }
    }
    SLOT.set(Some(copy));
    let _restore = Restore;
    f()
}
