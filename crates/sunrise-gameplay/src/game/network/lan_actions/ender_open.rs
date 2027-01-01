//! Ender chest opens across player turns: the exact open an action pins, and the retired guest-turn handoff.
use super::*;
use crate::game::server_side::Players;
use crate::game::server_side::players::Member;
use sunrise_gameplay_common::game::CommonLevel;
use sunrise_gameplay_common::game::transactions::{LevelKey, WindowGuard};
use sunrise_level::block_entities::BlockEntityIdentity;

/// One ender chest open: the level, the live block entity and the window it opens.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::game) struct EnderOpen {
    pub level: LevelKey,
    pub pos: (i32, i32, i32),
    pub block_entity: BlockEntityIdentity,
    pub window: WindowGuard,
}

/// An ender chest open taken before any open hook runs, still waiting for its window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::game) struct PendingEnderOpen {
    pub level: LevelKey,
    pub pos: (i32, i32, i32),
    pub block_entity: BlockEntityIdentity,
}

impl PendingEnderOpen {
    /// None when no live block entity stands at `pos`: nothing is created for it.
    pub(in crate::game) fn capture(level: &CommonLevel, pos: (i32, i32, i32)) -> Option<Self> {
        Some(Self {
            level: LevelKey::of(level),
            pos,
            block_entity: level.world.block_entities.identity(pos)?,
        })
    }

    pub(in crate::game) fn pair(self, window: WindowGuard) -> EnderOpen {
        EnderOpen {
            level: self.level,
            pos: self.pos,
            block_entity: self.block_entity,
            window,
        }
    }
}

impl EnderOpen {
    /// All four fields must still hold: a replaced chest or another level ends the open.
    pub(in crate::game) fn holds(&self, level: &CommonLevel, window: WindowGuard) -> bool {
        self.level == LevelKey::of(level)
            && self.window == window
            && self.block_entity.position == [self.pos.0, self.pos.1, self.pos.2]
            && level.world.block_entities.identity(self.pos) == Some(self.block_entity)
    }
}

/// Retired: a guest turn leaves the suspended record's ender open untouched.
#[derive(Clone, Copy)]
pub(in crate::game) struct OuterEnder;

impl OuterEnder {
    pub(in crate::game) fn capture(_outer: &PlayerRecord) -> Self {
        Self
    }

    pub(in crate::game) fn park(
        _players: &mut Players,
        _outer: Member,
        _world: &mut sunrise_level::world::World,
    ) {
    }

    pub(in crate::game) fn restore(
        self,
        _players: &mut Players,
        _outer: Member,
        _world: &mut sunrise_level::world::World,
    ) {
    }
}
