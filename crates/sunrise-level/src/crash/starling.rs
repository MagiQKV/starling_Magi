//! Starling's part of crash.rs: what Starling adds there lives here, so a sync with Sunrise meets
//! only the `mod` line.

/// What the panic hook does first for a panic it reports: the client's
/// `graphics::forget_start_markers_after_panic`, which the client hands over at its start
/// ([`after_panic`]). This crate cannot reach the client's graphics.
static AFTER_PANIC: std::sync::OnceLock<fn()> = std::sync::OnceLock::new();

/// Sets what a reported panic does first (a panic is the game's, not the graphics driver's: the
/// next start keeps its graphics API).
pub fn after_panic(hook: fn()) {
    let _ = AFTER_PANIC.set(hook);
}

pub(super) fn run_after_panic() {
    if let Some(hook) = AFTER_PANIC.get() {
        hook();
    }
}
