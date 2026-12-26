//! Starling: the phone's controllers for Sunrise's controllers mod. gilrs has no Android backend,
//! so on a phone the game reads the controllers from Android's input events
//! (crates/sunrise-client/src/android.rs) and offers them here ([`provide`], android_lib.rs); the
//! mod, a built-in the APK carries, reads them instead of gilrs (its `hardware/starling.rs`) and
//! [`claim`]s them, so the game's own pad (game/starling/pad.rs) leaves them to it and keeps the
//! touch controls, GoyControl and the keypad. With the mod turned off on the Mods page nothing
//! claims them and the game's pad plays them, as before the mod came to the phone.
//!
//! No dependencies: the game and the mod each have their own copy of the pad's types (the mod's
//! `gamepad.rs`, sunrise-client-input's), so a reading crosses as plain numbers.
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

/// The bit of each button in [`Reading::buttons`], by its name in `sunrise-controller.txt`: the
/// order of both copies' `Button::ALL` (each side's tests check theirs against it).
pub const BUTTONS: [&str; 16] = [
    "south", "east", "west", "north", "lb", "rb", "lt", "rt", "select", "start", "ls", "rs", "up",
    "down", "left", "right",
];

/// A controller's inputs at one moment, as both copies' `PadState`: sticks `[x, y]` with right and
/// up positive, triggers 0 to 1.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Reading {
    /// The buttons held, bit `i` for [`BUTTONS`]`[i]`.
    pub buttons: u32,
    pub left: [f32; 2],
    pub right: [f32; 2],
    pub triggers: [f32; 2],
}

/// What the game knows of a controller: its name and maker (USB vendor id), for its button
/// pictures and the mod's `pad status`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Controller {
    pub name: String,
    pub vendor: Option<u16>,
    pub product: Option<u16>,
}

/// The game's side, given once at the start.
#[derive(Clone, Copy)]
pub struct Source {
    /// The controller used last (Android's device id) and its state; `None` before one was used.
    pub active: fn() -> Option<(i32, Reading)>,
    /// A controller's name and maker; asked once per controller, as it is a call into Java.
    pub describe: fn(i32) -> Controller,
    /// Vibrate a controller for `millis` ms, its heavy motor at `strong` and its light one at
    /// `weak` (0 to 1).
    pub vibrate: fn(device: i32, millis: u32, strong: f32, weak: f32),
}

static SOURCE: OnceLock<Source> = OnceLock::new();
static CLAIMED: AtomicBool = AtomicBool::new(false);
static RUMBLE: AtomicBool = AtomicBool::new(true);

/// The game's vibration switch (the launcher's "Vibrate", the touch layout's `vibrate`), which
/// the mod's rumble obeys too: with it off the controller stays still, as it did when the game's
/// own pad played it (#1356).
pub fn allow_rumble(on: bool) {
    RUMBLE.store(on, Ordering::Relaxed);
}

/// Whether the game lets the controller rumble ([`allow_rumble`]).
pub fn rumble_allowed() -> bool {
    RUMBLE.load(Ordering::Relaxed)
}

/// The game offers the phone's controllers (once; a second offer is ignored).
pub fn provide(source: Source) {
    let _ = SOURCE.set(source);
}

/// The phone's controllers, when the game offered them.
pub fn source() -> Option<&'static Source> {
    SOURCE.get()
}

/// The controllers mod plays the phone's controllers from now on.
pub fn claim() {
    CLAIMED.store(true, Ordering::Relaxed);
}

/// Whether the controllers mod plays the phone's controllers (it is on): the game's pad leaves
/// them alone.
pub fn claimed() -> bool {
    CLAIMED.load(Ordering::Relaxed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_button_names_are_the_sixteen_of_the_settings_file() {
        let mut names = BUTTONS.to_vec();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), 16);
    }

    #[test]
    fn a_claim_is_seen_and_a_second_offer_is_ignored() {
        fn none() -> Option<(i32, Reading)> {
            None
        }
        fn one() -> Option<(i32, Reading)> {
            Some((7, Reading::default()))
        }
        fn describe(_: i32) -> Controller {
            Controller::default()
        }
        fn vibrate(_: i32, _: u32, _: f32, _: f32) {}
        provide(Source {
            active: one,
            describe,
            vibrate,
        });
        provide(Source {
            active: none,
            describe,
            vibrate,
        });
        assert_eq!(source().and_then(|s| (s.active)()).map(|(d, _)| d), Some(7));
        claim();
        assert!(claimed());
    }
}
