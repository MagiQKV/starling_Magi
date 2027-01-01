//! Starling's API layer for a Sunrise mod written for an older Sunrise: a call whose shape changed since, in
//! its old shape over the new one, as the change's record says (`migrate` in
//! crates/sunrise-mod-vocab/changes/<change>.toml). tools/android_compat/fixes.py puts this module in a mod
//! and points the old calls here when the compiler finds them.
#![allow(dead_code, unused_imports)]

use mod_api::{
    BlockEntityRef, BlockFace, ClipBlock, ClipFluid, ClipHit, ClipOutcome, CollisionContext,
    EntityId, EntityRef, Host, Incarnation, LevelRef, PlayerRef,
};

/// `level-clip-collision-context`: `level.clip(host, from, to, blocks, fluids)` as it was, an
/// `Option<ClipHit>`. The ray reads shapes with no entity (`CollisionContext::Empty`, the old
/// behaviour); a miss is the old miss (`miss` set, at `to`), and so is a ray that reached an
/// unloaded column, which the old ray read as air; an error is the old `None`.
pub trait ClipAsBefore {
    fn clip_as_before(
        self,
        host: &dyn Host,
        from: [f64; 3],
        to: [f64; 3],
        blocks: ClipBlock,
        fluids: ClipFluid,
    ) -> Option<ClipHit>;
}

impl ClipAsBefore for LevelRef {
    fn clip_as_before(
        self,
        host: &dyn Host,
        from: [f64; 3],
        to: [f64; 3],
        blocks: ClipBlock,
        fluids: ClipFluid,
    ) -> Option<ClipHit> {
        match self.clip(host, from, to, blocks, fluids, CollisionContext::Empty) {
            Ok(ClipOutcome::Hit(hit)) => Some(hit),
            Ok(_) => Some(miss(from, to)),
            Err(_) => None,
        }
    }
}

/// `BlockHitResult.miss`: at the ray's end, facing the nearest direction toward `from - to`
/// (`Direction.getApproximateNearest`).
fn miss(from: [f64; 3], to: [f64; 3]) -> ClipHit {
    let d = [from[0] - to[0], from[1] - to[1], from[2] - to[2]];
    let face = if d[0].abs() >= d[1].abs() && d[0].abs() >= d[2].abs() {
        if d[0] > 0.0 {
            BlockFace::East
        } else {
            BlockFace::West
        }
    } else if d[1].abs() >= d[2].abs() {
        if d[1] > 0.0 {
            BlockFace::Up
        } else {
            BlockFace::Down
        }
    } else if d[2] > 0.0 {
        BlockFace::South
    } else {
        BlockFace::North
    };
    ClipHit {
        miss: true,
        block: [
            to[0].floor() as i32,
            to[1].floor() as i32,
            to[2].floor() as i32,
        ],
        face,
        location: to,
        inside: false,
        world_border: false,
    }
}

/// `player-record-and-body-handles`: `player.entity()` as it was, the entity of the player's body.
/// The body is asked of the host now, and a player can have none (dead and not back yet): the
/// answer is then a handle that names no entity, which every read and write refuses, as the old
/// handle of a body that was gone did.
pub trait EntityBefore {
    fn entity_before(self, host: &dyn Host) -> EntityRef;
}

impl EntityBefore for PlayerRef {
    fn entity_before(self, host: &dyn Host) -> EntityRef {
        const NOBODY: EntityId = match EntityId::new(u32::MAX) {
            Some(id) => id,
            None => unreachable!(),
        };
        const NEVER: Incarnation = match Incarnation::new(u64::MAX) {
            Some(incarnation) => incarnation,
            None => unreachable!(),
        };
        self.body(host).map_or_else(
            || EntityRef::new(self.epoch(), NOBODY, NEVER),
            |body| body.entity(),
        )
    }
}

/// `in-place-and-in-transaction-refusals-removed`: `level.in_place(host)` as it was, whether the
/// level is the one the server ticks now (`Host::dimension`, "the level in place").
pub trait InPlaceBefore {
    fn in_place_before(&self, host: &dyn Host) -> bool;
}

impl InPlaceBefore for LevelRef {
    fn in_place_before(&self, host: &dyn Host) -> bool {
        host.level(host.dimension()) == Some(*self)
    }
}

/// `BlockEntityRef::level` with the host it took: None once the block entity is gone (the change's
/// record: `position(host)` says whether it is there).
pub trait LevelBefore {
    fn level_before(self, host: &dyn Host) -> Option<LevelRef>;
}

impl LevelBefore for BlockEntityRef {
    fn level_before(self, host: &dyn Host) -> Option<LevelRef> {
        self.position(host).map(|_| self.level())
    }
}
