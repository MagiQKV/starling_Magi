//! The `level_signals` area: redstone power at a position, and whether a block conducts it. Host method declarations; access defaults and game forwarders are generated.
#![allow(unused_variables)]
use crate::*;
/// The handles' reads of the `level_signals` area, implemented by the game and reached through [`Backend`].
// hidden: a handle's backend, reached through `Backend`; mods call the handle, never this trait
#[doc(hidden)]
#[sunrise_mod_api_macros::host_area]
pub trait LevelSignalsBackend {
    /// Side: server.
    /// `BlockState.isRedstoneConductor(level, pos)` of the block at `pos`: whether it passes
    /// redstone power through it (a full block that conducts: stone yes; glass, slabs and
    /// pistons' heads no). It takes the level and position as vanilla's call does. None for a
    /// stale handle, a client or an unloaded `pos`; a read never loads a chunk.
    fn level_is_redstone_conductor(&self, level: LevelRef, pos: [i32; 3]) -> Option<bool>;
    /// Side: server.
    /// How strongly the block at `pos` powers the block on its `direction` side, power it
    /// conducts included (`SignalGetter.getSignal(pos, direction)`, as a block reads its
    /// neighbour `pos` that lies `direction` from it), 0 to 15. None for another level, a stale
    /// handle or a client. Takes a shared host and opens no transaction.
    fn level_signal(&self, level: LevelRef, pos: [i32; 3], direction: Direction) -> Option<i32>;
    /// Side: server.
    /// The strong power alone that the block at `pos` gives that way
    /// (`SignalGetter.getDirectSignal(pos, direction)`), 0 to 15. None as for `signal`.
    fn level_direct_signal(
        &self,
        level: LevelRef,
        pos: [i32; 3],
        direction: Direction,
    ) -> Option<i32>;
    /// Side: server.
    /// The strongest strong power reaching the block at `pos` from its six neighbours
    /// (`SignalGetter.getDirectSignalTo`), 0 to 15. None as for `signal`.
    fn level_direct_signal_to(&self, level: LevelRef, pos: [i32; 3]) -> Option<i32>;
    /// Side: server.
    /// The strongest power reaching the block at `pos` from its six neighbours
    /// (`SignalGetter.getBestNeighborSignal`, what a dispenser or a piston reads), 0 to 15.
    /// None as for `signal`.
    fn level_best_neighbor_signal(&self, level: LevelRef, pos: [i32; 3]) -> Option<i32>;
    /// Side: server.
    /// Whether any neighbour powers the block at `pos` (`SignalGetter.hasNeighborSignal`),
    /// asking no side past the first that does. False where `signal` is None.
    fn level_has_neighbor_signal(&self, level: LevelRef, pos: [i32; 3]) -> bool;
    /// Side: server.
    /// Whether `target` would be powered (`SignalGetter.hasNeighborSignal`, either half of a
    /// door as `DoorBlock` reads it) once the button or lever at `switch` is used
    /// ([`LevelRef::press_button`], [`LevelRef::pull_lever`]); nothing is changed. Covers
    /// the switch's own output, direct or conducted through the block it is mounted on, and
    /// power the target already has; wire, repeaters and other components that update only
    /// after a real use are not simulated. A lever that is on would be off after use.
    /// Signal Parts of other blocks are asked as in a real update but read the live level,
    /// not the used switch, so a Part that looks at the switch itself sees it unused.
    /// `Ok(false)` when `switch` holds neither. `Err(Stale)` for a stale handle,
    /// `Err(Unavailable)` on a client and for an unloaded or out-of-height position.
    fn level_switch_would_power(
        &self,
        level: LevelRef,
        switch: [i32; 3],
        target: [i32; 3],
    ) -> Result<bool, LevelReadError>;
}
