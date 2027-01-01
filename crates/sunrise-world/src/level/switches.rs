//! Using a button or lever without a player, and what using one would power.
use super::{
    Behaviours, LevelAccess, Signals, Ticks, classes::Class, redstone::door_other_half,
    signal_access::SignalAccess, update::rel,
};
use crate::registry::BlockStateId;
use sunrise_core::{geometry::Direction, position::BlockPos};

/// The level with one cell reading as `state`.
struct Overlay<'a, L: SignalAccess + ?Sized> {
    base: &'a L,
    pos: BlockPos,
    state: BlockStateId,
}

impl<L: SignalAccess + ?Sized> SignalAccess for Overlay<'_, L> {
    fn block_state(&self, pos: BlockPos) -> BlockStateId {
        if pos == self.pos {
            self.state
        } else {
            self.base.block_state(pos)
        }
    }
    fn shulker_is_closed(&self, pos: BlockPos) -> Option<bool> {
        self.base.shulker_is_closed(pos)
    }
    fn published_collision_shape(
        &self,
        pos: BlockPos,
        state: BlockStateId,
    ) -> Option<sunrise_core::geometry::VoxelShape> {
        self.base.published_collision_shape(pos, state)
    }
    fn adjust_signal_source(&self, state: BlockStateId, vanilla: bool) -> bool {
        self.base.adjust_signal_source(state, vanilla)
    }
    fn has_weak_power_hook(&self) -> bool {
        self.base.has_weak_power_hook()
    }
    fn adjust_should_check_weak_power(
        &self,
        pos: BlockPos,
        state: BlockStateId,
        direction: Direction,
        vanilla: bool,
    ) -> bool {
        self.base
            .adjust_should_check_weak_power(pos, state, direction, vanilla)
    }
    fn has_redstone_wire_connection_hook(&self) -> bool {
        self.base.has_redstone_wire_connection_hook()
    }
    fn adjust_should_redstone_wire_connect_to(
        &self,
        pos: BlockPos,
        state: BlockStateId,
        direction: Option<Direction>,
        vanilla: bool,
    ) -> bool {
        self.base
            .adjust_should_redstone_wire_connect_to(pos, state, direction, vanilla)
    }
    fn adjust_signal(
        &self,
        pos: BlockPos,
        state: BlockStateId,
        direction: Direction,
        direct: bool,
        vanilla: i32,
    ) -> i32 {
        self.base
            .adjust_signal(pos, state, direction, direct, vanilla)
    }
    fn block_entity_signal(&self, pos: BlockPos, state: BlockStateId, direction: Direction) -> i32 {
        self.base.block_entity_signal(pos, state, direction)
    }
}

impl Behaviours {
    /// Whether `state` is a button that `press_button` would press.
    pub fn is_unpressed_button(&self, state: BlockStateId) -> bool {
        self.data(state).is(Class::Button) && !self.table.bool(state, self.props.powered)
    }
    /// Whether `state` is a lever that `pull_lever` would pull.
    pub fn is_lever(&self, state: BlockStateId) -> bool {
        self.data(state).is(Class::Lever)
    }
    /// `ButtonBlock.press`; false, with nothing done, for another block or a pressed button.
    pub fn press_button<L: LevelAccess + ?Sized>(
        &self,
        level: &mut L,
        ticks: &mut Ticks,
        pos: BlockPos,
        by: mod_api::GameEventContext,
    ) -> bool {
        let mut sim = self.sim(level, ticks);
        let state = sim.state(pos);
        if !self.data(state).is(Class::Button) || self.table.bool(state, self.props.powered) {
            return false;
        }
        sim.button_press(pos, state, Some(by));
        true
    }
    /// `LeverBlock.pull`; false, with nothing done, for another block.
    pub fn pull_lever<L: LevelAccess + ?Sized>(
        &self,
        level: &mut L,
        ticks: &mut Ticks,
        pos: BlockPos,
        by: mod_api::GameEventContext,
    ) -> bool {
        let mut sim = self.sim(level, ticks);
        let state = sim.state(pos);
        if !self.data(state).is(Class::Lever) {
            return false;
        }
        sim.lever_pull(pos, state, Some(by));
        true
    }
    /// Whether `target` (either half of a door) has a neighbour signal once the button or lever
    /// at `switch` is used; None when `switch` holds neither. Signals carried by wire,
    /// repeaters or other components update only after a real use and are not simulated.
    /// Signal Parts of other blocks read the live level, not the used switch.
    pub fn powered_after_use<L: SignalAccess + ?Sized>(
        &self,
        level: &L,
        ticks: &Ticks,
        switch: BlockPos,
        target: BlockPos,
    ) -> Option<bool> {
        let state = level.block_state(switch);
        let data = self.data(state);
        let used = if data.is(Class::Button) {
            self.table.set_bool(state, self.props.powered, true)
        } else if data.is(Class::Lever) {
            self.table.cycle(state, self.props.powered)
        } else {
            return None;
        };
        let view = Overlay {
            base: level,
            pos: switch,
            state: used,
        };
        let signals: Signals<'_, Overlay<'_, L>> = self.signals(&view, ticks);
        let there = signals.state(target);
        Some(
            signals.has_neighbor_signal(target)
                || (self.data(there).is(Class::Door)
                    && signals.has_neighbor_signal(rel(target, door_other_half(self, there)))),
        )
    }
}
