//! A mob's position writes inside its tick that are not its walk: `Entity.teleportTo`
//! (`snapTo`: an enderman's, a pet's to its owner, a cat's morning gift, a shulker's, a dismount)
//! and `setPos` (a villager laid in its bed or standing up from it, a size change's nudge). Each
//! is one position update of its own (`setPosRaw`, then `EntityInLevelCallback.onMove`), which
//! `entity_entering_section` tells, so a mob that teleports twice and then walks has made three.
//! Mob code moves the mob with [`snap_to`] or [`set_pos`]; each write is captured by the
//! thread-local section-write collector while the game ticks mobs with the hook listened to.

use super::super::Mob;
use crate::store::base::EntityBase;
use crate::store::entity_store::SyncBits;
use sunrise_core::geometry::Vec3;

/// `snapTo`: the position and the old position (`xo`) move together, and the motion stays.
pub fn snap_to(m: &mut Mob, base: &mut EntityBase, at: Vec3) -> SyncBits {
    snap_to_with(m, base, at, None)
}

/// `snapTo` with a live section observer supplied by the owning mob tick.
pub fn snap_to_with(
    m: &mut Mob,
    base: &mut EntityBase,
    at: Vec3,
    observer: Option<super::section_writes::Observer>,
) -> SyncBits {
    m.previous = at;
    set_pos_with(m, base, at, observer)
}

/// `Entity.clearMovementThisTick`: what a teleport leaves a mob and a dimension change (a new entity) starts it with.
pub fn forget_moves(m: &mut Mob) {
    m.moves.clear();
}

/// A teleport's move: `snapTo`, then `clearMovementThisTick`.
pub fn teleport_set_position(m: &mut Mob, base: &mut EntityBase, at: Vec3) -> SyncBits {
    forget_moves(m);
    snap_to(m, base, at)
}

/// `setPos`: the position moves, the old position (`xo`) stays.
pub fn set_pos(m: &mut Mob, base: &mut EntityBase, at: Vec3) -> SyncBits {
    set_pos_with(m, base, at, None)
}

/// `setPos` with a live section observer supplied by the owning mob tick.
pub fn set_pos_with(
    m: &mut Mob,
    base: &mut EntityBase,
    at: Vec3,
    observer: Option<super::section_writes::Observer>,
) -> SyncBits {
    let from = base.position();
    let sync = if m.species() == super::super::Species::Shulker {
        let peek = m.extra.counter;
        super::super::shulker::set_pos(m, base, at);
        if m.extra.counter != peek {
            SyncBits::NEEDS
        } else {
            SyncBits::EMPTY
        }
    } else {
        super::super::set_base_position(base, at);
        SyncBits::EMPTY
    };
    let at = base.position();
    if let Some(emission) = &mut m.movement_emission {
        // Exclude only this write's displacement. A walk earlier in this
        // tick still contributes its distance and landing state.
        emission.last = [
            at.x - (from.x - emission.last[0]),
            at.y - (from.y - emission.last[1]),
            at.z - (from.z - emission.last[2]),
        ];
    }
    super::section_writes::record_with(base.id.get(), base.key(), from, at, observer);
    sync
}
