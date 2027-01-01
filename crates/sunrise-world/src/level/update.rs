//! `Level.setBlock`, `LevelChunk.setBlockState` and the
//! `CollectingNeighborUpdater` that orders neighbour and shape updates.
use super::{
    Behaviours, LevelAccess, LevelEvent, Signals, Sim, classes::Class, flags,
    orientation::Orientation, states::BlockId,
};
use crate::{fluid::FluidState, registry::BlockStateId};
use sunrise_core::{
    geometry::Direction,
    position::BlockPos,
    random::{LevelRandom, RandomSource},
    ticks::{ScheduleResult, TickPriority},
};

impl Behaviours {
    /// Whether an existing block entity survives this state change. Vanilla's
    /// `shouldChangedStateKeepBlockEntity` also keeps copper chests and copper
    /// golem statues across their weathering states.
    pub fn keeps_block_entity(&self, old: BlockStateId, new: BlockStateId) -> bool {
        let (old, new) = (self.block(old), self.block(new));
        let tags = &self.tags;
        old == new
            || (tags.copper_chests.contains(old) && tags.copper_chests.contains(new))
            || (tags.copper_golem_statues.contains(old) && tags.copper_golem_statues.contains(new))
    }

    /// The post-state half of `Level.setBlock` for a cell already stored as `now`; false when it no longer reads `now`.
    pub fn publish_committed_block<L: LevelAccess + ?Sized>(
        &self,
        level: &mut L,
        ticks: &mut super::Ticks,
        pos: BlockPos,
        was: BlockStateId,
        now: BlockStateId,
        update_flags: i32,
        removal_updates: u8,
        ensure_entity: impl FnOnce(&mut L, BlockPos, BlockStateId),
    ) -> bool {
        self.sim(level, ticks).publish_committed_block(
            pos,
            was,
            now,
            update_flags,
            removal_updates,
            flags::UPDATE_LIMIT,
            ensure_entity,
        )
    }
}

/// `NeighborUpdater.UPDATE_ORDER`.
pub(crate) const UPDATE_ORDER: [Direction; 6] = [
    Direction::West,
    Direction::East,
    Direction::Down,
    Direction::Up,
    Direction::North,
    Direction::South,
];
/// `BlockBehaviour.UPDATE_SHAPE_ORDER`.
pub(crate) const UPDATE_SHAPE_ORDER: [Direction; 6] = [
    Direction::West,
    Direction::East,
    Direction::North,
    Direction::South,
    Direction::Down,
    Direction::Up,
];
pub(crate) const HORIZONTAL: [Direction; 4] = [
    Direction::North,
    Direction::East,
    Direction::South,
    Direction::West,
];

/// `MinecraftServer.getMaxChainedNeighborUpdates` default.
const MAX_CHAINED_NEIGHBOR_UPDATES: i32 = 1_000_000;

pub(crate) fn rel(pos: BlockPos, direction: Direction) -> BlockPos {
    let [x, y, z] = direction.normal();
    pos.offset(x, y, z)
}
pub(crate) fn above(pos: BlockPos) -> BlockPos {
    pos.offset(0, 1, 0)
}
pub(crate) fn below(pos: BlockPos) -> BlockPos {
    pos.offset(0, -1, 0)
}

#[derive(Clone, Copy, Debug)]
enum Update {
    Shape {
        direction: Direction,
        neighbor_state: BlockStateId,
        pos: BlockPos,
        neighbor_pos: BlockPos,
        flags: i32,
        limit: i32,
    },
    Simple {
        pos: BlockPos,
        block: BlockId,
        orientation: Option<Orientation>,
    },
    Full {
        state: BlockStateId,
        pos: BlockPos,
        block: BlockId,
        orientation: Option<Orientation>,
        moved: bool,
    },
    Multi {
        source: BlockPos,
        block: BlockId,
        orientation: Option<Orientation>,
        skip: Option<Direction>,
        index: usize,
    },
}

enum Step {
    Shape {
        direction: Direction,
        neighbor_state: BlockStateId,
        pos: BlockPos,
        neighbor_pos: BlockPos,
        flags: i32,
        limit: i32,
    },
    Neighbor {
        state: Option<BlockStateId>,
        pos: BlockPos,
        block: BlockId,
        orientation: Option<Orientation>,
        moved: bool,
    },
}

#[derive(Default)]
pub(crate) struct NeighborUpdater {
    stack: Vec<Update>,
    added: Vec<Update>,
    /// State-change notices of the writes made while the updates ran, in the order of the
    /// writes, heard once the updates have all run.
    notices: std::collections::VecDeque<(BlockPos, BlockStateId, BlockStateId)>,
    count: i32,
}

impl Update {
    /// `runNext`: the update to execute now and whether more remain.
    fn next(&mut self, level: &mut (impl LevelAccess + ?Sized)) -> (Step, bool) {
        match *self {
            Self::Shape {
                direction,
                neighbor_state,
                pos,
                neighbor_pos,
                flags,
                limit,
            } => (
                Step::Shape {
                    direction,
                    neighbor_state,
                    pos,
                    neighbor_pos,
                    flags,
                    limit,
                },
                false,
            ),
            Self::Simple {
                pos,
                block,
                orientation,
            } => (
                Step::Neighbor {
                    state: None,
                    pos,
                    block,
                    orientation,
                    moved: false,
                },
                false,
            ),
            Self::Full {
                state,
                pos,
                block,
                orientation,
                moved,
            } => (
                Step::Neighbor {
                    state: Some(state),
                    pos,
                    block,
                    orientation,
                    moved,
                },
                false,
            ),
            Self::Multi {
                source,
                block,
                skip,
                ref mut orientation,
                ref mut index,
            } => {
                let direction = UPDATE_ORDER[*index];
                let state = level.block_state(rel(source, direction));
                let context = if level.redstone_experiments() {
                    let initial = orientation.get_or_insert_with(|| {
                        let initial = Orientation::random(level.random())
                            .with_side_bias(super::orientation::SideBias::Left);
                        skip.map_or(initial, |d| initial.with_front(d.opposite()))
                    });
                    Some(initial.with_front(direction))
                } else {
                    None
                };
                *index += 1;
                if *index < UPDATE_ORDER.len() && Some(UPDATE_ORDER[*index]) == skip {
                    *index += 1;
                }
                (
                    Step::Neighbor {
                        state: Some(state),
                        pos: rel(source, direction),
                        block,
                        orientation: context,
                        moved: false,
                    },
                    *index < UPDATE_ORDER.len(),
                )
            }
        }
    }
}

/// A stored block write paused before block-entity removal and neighbor effects.
#[must_use]
pub struct BlockWrite {
    pos: BlockPos,
    state: BlockStateId,
    old: BlockStateId,
    flags: i32,
    remove_entity: bool,
}

impl BlockWrite {
    /// The removal whose pre-effects must run with the old row still resident.
    pub fn effectful_removal(&self) -> Option<BlockStateId> {
        (self.remove_entity && self.flags & flags::UPDATE_SKIP_BLOCK_ENTITY_SIDEEFFECTS == 0)
            .then_some(self.old)
    }
}

impl<L: LevelAccess + ?Sized> Sim<'_, L> {
    pub fn fluid_at(&self, pos: BlockPos) -> FluidState {
        self.b.fluid(self.state(pos))
    }
    pub fn random(&mut self) -> &mut LevelRandom {
        self.level.random()
    }
    pub fn emit(&mut self, event: LevelEvent) {
        if let Some(placement) = &mut self.ticks.placement {
            placement.push(super::ticks::PlacementOperation::Effect(
                super::ticks::PlacementEffect::LevelEvent(event),
            ));
        } else {
            self.level.emit(event);
        }
    }
    /// `TntBlock.prime` without a source: `new PrimedTnt` draws its push angle
    /// from the level random, then the primed sound and `prime_fuse` event.
    pub(crate) fn prime_tnt(&mut self, pos: BlockPos) {
        let rot = self.random().next_double() * f64::from(std::f32::consts::TAU);
        self.emit(LevelEvent::PrimeTnt { pos, rot });
        self.sound(
            pos,
            &std::sync::Arc::from("minecraft:entity.tnt.primed"),
            1.0,
            1.0,
        );
        self.game_event(pos, "minecraft:prime_fuse");
    }
    pub fn level_event(&mut self, id: i32, pos: BlockPos, data: i32) {
        self.level_event_from(None, id, pos, data);
    }

    pub fn level_event_from(
        &mut self,
        source: Option<super::LevelEventPlayer>,
        id: i32,
        pos: BlockPos,
        data: i32,
    ) {
        self.level.emit(LevelEvent::LevelEvent {
            id,
            pos,
            data,
            source,
        });
    }
    pub fn sound(&mut self, pos: BlockPos, sound: &std::sync::Arc<str>, volume: f32, pitch: f32) {
        self.level.emit(LevelEvent::Sound {
            pos,
            sound: sound.clone(),
            source: None,
            volume,
            pitch,
        });
    }
    pub(super) fn fence_gate_sound(&mut self, pos: BlockPos, sound: Option<std::sync::Arc<str>>) {
        // Keep the pitch draw even when the gate has no sound at this site.
        let pitch = self.random().next_float() * 0.1 + 0.9;
        if let Some(sound) = sound {
            self.level.emit(LevelEvent::Sound {
                pos,
                sound,
                source: Some(super::LevelSoundSource::Blocks),
                volume: 1.0,
                pitch,
            });
        }
    }
    pub fn game_event(&mut self, pos: BlockPos, event: &'static str) {
        self.emit(LevelEvent::GameEvent {
            pos,
            event,
            state: None,
        });
    }
    /// `Level.gameEvent(event, pos, Context.of(state))`.
    pub(crate) fn game_event_state(
        &mut self,
        pos: BlockPos,
        event: &'static str,
        state: BlockStateId,
    ) {
        self.level.emit(LevelEvent::GameEvent {
            pos,
            event,
            state: Some(state),
        });
    }
    pub fn block_of(&self, state: BlockStateId) -> BlockId {
        self.b.table.block(state)
    }
    pub(crate) fn is_in_valid_bounds(&self, pos: BlockPos) -> bool {
        pos.y >= self.level.min_y()
            && pos.y < self.level.max_y()
            && (-30_000_000..30_000_000).contains(&pos.x)
            && (-30_000_000..30_000_000).contains(&pos.z)
    }

    // ---- scheduled ticks ----
    pub fn schedule_tick(&mut self, pos: BlockPos, block: BlockId, delay: i32) -> ScheduleResult {
        self.schedule_tick_priority(pos, block, delay, TickPriority::Normal)
    }
    pub(crate) fn schedule_tick_priority(
        &mut self,
        pos: BlockPos,
        block: BlockId,
        delay: i32,
        priority: TickPriority,
    ) -> ScheduleResult {
        let time = self.level.game_time();
        self.ticks.schedule_block(time, pos, block, delay, priority)
    }
    pub fn schedule_fluid_tick(
        &mut self,
        pos: BlockPos,
        fluid: crate::fluid::FluidKind,
        delay: i32,
    ) -> ScheduleResult {
        let time = self.level.game_time();
        self.ticks.schedule_fluid(time, pos, fluid, delay)
    }

    // ---- Level.setBlock ----
    pub fn set_block(&mut self, pos: BlockPos, state: BlockStateId, flags: i32) -> bool {
        self.set_block_limit(pos, state, flags, flags::UPDATE_LIMIT)
    }
    pub(crate) fn set_block_and_update(&mut self, pos: BlockPos, state: BlockStateId) -> bool {
        self.set_block(pos, state, flags::UPDATE_ALL)
    }
    pub fn set_block_limit(
        &mut self,
        pos: BlockPos,
        state: BlockStateId,
        update_flags: i32,
        limit: i32,
    ) -> bool {
        if self.ticks.placement.is_some()
            && (!self.is_in_valid_bounds(pos) || !self.level.is_loaded(pos))
        {
            return false;
        }
        if let Some(placement) = &mut self.ticks.placement {
            if self.level.block_state(pos) == state || self.level.set_raw(pos, state).is_none() {
                return false;
            }
            placement.push(super::ticks::PlacementOperation::Write(
                pos,
                state,
                update_flags,
            ));
            return true;
        }
        let Some(write) = self.begin_block_write(pos, state, update_flags) else {
            return false;
        };
        self.finish_block_write(write, None, limit, LevelAccess::ensure_block_entity)
    }

    pub(super) fn finish_block_write(
        &mut self,
        write: BlockWrite,
        removal_updates: Option<u8>,
        limit: i32,
        ensure_entity: impl FnOnce(&mut L, BlockPos, BlockStateId),
    ) -> bool {
        let (pos, state, old, update_flags) = (write.pos, write.state, write.old, write.flags);
        if !self.finish_chunk_write(write, removal_updates, ensure_entity) {
            return false;
        }
        let new = self.state(pos);
        if new == state {
            if update_flags & flags::UPDATE_CLIENTS != 0
                && (!self.level.is_client_side() || update_flags & flags::UPDATE_INVISIBLE == 0)
            {
                self.level.send_block_updated(pos);
            }
            // The two-argument LevelAccessor.updateNeighborsAt is a no-op on ClientLevel.
            if update_flags & flags::UPDATE_NEIGHBORS != 0 && !self.level.is_client_side() {
                let old_block = self.block_of(old);
                self.update_neighbors_at(pos, old_block);
                if self.has_analog_output(state) {
                    let block = self.block_of(state);
                    self.update_neighbour_for_output_signal(pos, block);
                }
            }
            if update_flags & flags::UPDATE_KNOWN_SHAPE == 0 && limit > 0 {
                let neighbour_flags =
                    update_flags & !(flags::UPDATE_NEIGHBORS | flags::UPDATE_SUPPRESS_DROPS);
                self.update_indirect_neighbour_shapes(old, pos, neighbour_flags, limit - 1);
                self.update_neighbour_shapes(state, pos, neighbour_flags, limit - 1);
                self.update_indirect_neighbour_shapes(state, pos, neighbour_flags, limit - 1);
            }
            // Level.setBlock ends with updatePOIOnBlockStateChange (NeoForge's onBlockStateChange).
            self.notify_state_change(pos, old, state);
        }
        true
    }
    /// A write inside a running neighbour update only queued its own updates, so its notice
    /// waits until they have all run, in the order of the writes, and is queued only when
    /// something listens; a write outside one has already run them.
    fn notify_state_change(&mut self, pos: BlockPos, old: BlockStateId, new: BlockStateId) {
        if self.ticks.updater.count == 0 {
            self.level.observe_block_state_change(pos, old, new);
        } else if self.level.observes_block_state_change(old, new) {
            self.ticks.updater.notices.push_back((pos, old, new));
        }
    }
    /// The storage and invalidations at the start of `LevelChunk.setBlockState`.
    pub(super) fn begin_block_write(
        &mut self,
        pos: BlockPos,
        state: BlockStateId,
        update_flags: i32,
    ) -> Option<BlockWrite> {
        if !self.is_in_valid_bounds(pos) || !self.level.is_loaded(pos) {
            return None;
        }
        let current = self.state(pos);
        if current == state {
            return None;
        }
        let old = self.level.set_raw(pos, state)?;
        if old == state {
            return None;
        }
        Some(self.stored_block_write(pos, old, state, update_flags))
    }

    /// The post-state half of `Level.setBlock` for a cell storage already holds as `state`; no row is touched here.
    pub(super) fn publish_committed_block(
        &mut self,
        pos: BlockPos,
        was: BlockStateId,
        state: BlockStateId,
        update_flags: i32,
        removal_updates: u8,
        limit: i32,
        ensure_entity: impl FnOnce(&mut L, BlockPos, BlockStateId),
    ) -> bool {
        if was == state
            || !self.is_in_valid_bounds(pos)
            || !self.level.is_loaded(pos)
            || self.state(pos) != state
        {
            return false;
        }
        let write = self.stored_block_write(pos, was, state, update_flags);
        self.finish_block_write(write, Some(removal_updates), limit, ensure_entity)
    }

    /// The invalidations that follow a block's storage write, and the paused write they hand on.
    fn stored_block_write(
        &mut self,
        pos: BlockPos,
        old: BlockStateId,
        state: BlockStateId,
        update_flags: i32,
    ) -> BlockWrite {
        // A wire's own power and shape feed neither cached wire input, so a
        // cascade's own writes keep its cache; any other write can change one.
        let wire = self.b.named.redstone_wire;
        let (old_wire, new_wire) = (self.b.is_block(old, wire), self.b.is_block(state, wire));
        if !old_wire || !new_wire {
            self.ticks.wire_graph.invalidate();
        } else {
            // Keep the node's copy of the power in step with the level.
            let power = self.b.table.int(state, self.b.props.power) as u8;
            self.ticks.wire_graph.set_power(pos, power);
        }
        self.level
            .observe_block_changed(pos, old, state, update_flags);
        let block_changed = self.block_of(old) != self.block_of(state);
        if block_changed && self.b.instance_of(old, super::classes::Class::Comparator) {
            // LevelChunk removes the old ComparatorBlockEntity with its output.
            self.ticks.comparator_outputs.remove(&pos);
        }
        let remove_entity = block_changed
            && self.block_of(old) != self.b.named.moving_piston
            && (self.b.has_flag(old, super::data::state_flags::BLOCK_ENTITY)
                || self.level.has_native_block_entity(old)
                || self.level.has_mod_block_entity(pos))
            && !self.b.keeps_block_entity(old, state);
        BlockWrite {
            pos,
            state,
            old,
            flags: update_flags,
            remove_entity,
        }
    }

    fn finish_chunk_write(
        &mut self,
        write: BlockWrite,
        removal_updates: Option<u8>,
        ensure_entity: impl FnOnce(&mut L, BlockPos, BlockStateId),
    ) -> bool {
        let BlockWrite {
            pos,
            old,
            state,
            flags: update_flags,
            remove_entity,
        } = write;
        let new_block = self.block_of(state);
        let block_changed = self.block_of(old) != new_block;
        if block_changed && self.block_of(old) == self.b.named.moving_piston {
            // PistonMovingBlockEntity.preRemoveSideEffects -> finalTick; the
            // block is already replaced, so only the entity goes away. The
            // extended base is MovingPistonBlock.destroy's, which only the
            // player-break path calls (player_destroy). A block entity it
            // carried (#3184) goes too, with its removal side effects.
            if let Some(piston) = self.remove_moving_piston(pos) {
                let side_effects = update_flags & flags::UPDATE_SKIP_BLOCK_ENTITY_SIDEEFFECTS == 0;
                self.land_carried(pos, piston.moved_state, false, side_effects);
            }
        } else if remove_entity {
            // A Game-backed write may already have run removal with live entity insertion.
            // Other adapters run the same removal here, before any neighbor updates.
            let updates = removal_updates.unwrap_or_else(|| {
                let side_effects = update_flags & flags::UPDATE_SKIP_BLOCK_ENTITY_SIDEEFFECTS == 0;
                self.level.remove_block_entity(pos, old, side_effects)
            });
            for _ in 0..updates {
                // JukeboxBlockEntity.onSongChanged.
                let block = self.block_of(old);
                self.update_neighbors_at(pos, block);
            }
        }
        let moved = update_flags & flags::UPDATE_MOVE_BY_PISTON != 0;
        let server_side = !self.level.is_client_side();
        if server_side
            && (block_changed
                || self
                    .b
                    .block_data(new_block)
                    .is(super::classes::Class::BaseRail))
            && (update_flags & flags::UPDATE_NEIGHBORS != 0 || moved)
        {
            self.affect_neighbors_after_removal(old, pos, moved);
        }
        if self.block_of(self.state(pos)) != new_block {
            return false;
        }
        if server_side && update_flags & flags::UPDATE_SKIP_ON_PLACE == 0 {
            self.on_place(state, pos, old, moved);
        }
        let landed = self.state(pos);
        if self.block_of(landed) == new_block {
            ensure_entity(self.level, pos, landed);
        }
        true
    }
    /// `MovingPistonBlock.destroy`: a `moving_piston` that goes away takes the
    /// piston base behind it with it when that base is extended (a head that was
    /// still moving over a base that finished extending). An unextended base, or
    /// no piston base at all, stays.
    pub(crate) fn destroy_moving_piston_base(&mut self, pos: BlockPos, state: BlockStateId) {
        let b = self.b;
        let Some(facing) = b.table.dir(state, b.props.facing) else {
            return;
        };
        let base = rel(pos, facing.opposite());
        let base_state = self.state(base);
        if b.data(base_state).is(Class::PistonBase) && b.table.bool(base_state, b.props.extended) {
            self.remove_block(base, false);
        }
    }

    /// `Level.removeBlock`.
    pub fn remove_block(&mut self, pos: BlockPos, moved_by_piston: bool) -> bool {
        let fluid = self.fluid_at(pos);
        let legacy = self.b.legacy_block(fluid);
        let replacement =
            self.level
                .adjust_remove_block(pos, self.state(pos), moved_by_piston, legacy);
        self.set_block(pos, replacement, 3 | if moved_by_piston { 64 } else { 0 })
    }
    /// `Level.destroyBlock(pos, dropResources, null, limit)`.
    pub fn destroy_block(&mut self, pos: BlockPos, drop: bool, limit: i32) -> bool {
        let state = self.state(pos);
        if self.b.is_air(state) {
            return false;
        }
        self.destroy_particles(pos, state);
        if drop {
            self.drop_resources(state, pos);
        }
        let fluid = self.fluid_at(pos);
        let legacy = self.b.legacy_block(fluid);
        let destroyed = self.set_block_limit(pos, legacy, 3, limit);
        if destroyed {
            self.game_event_state(pos, "minecraft:block_destroy", state);
        }
        destroyed
    }
    /// `Block.spawnDestroyParticles`: fire spawns none, straw beds their own.
    pub(crate) fn destroy_particles(&mut self, pos: BlockPos, state: BlockStateId) {
        if let Some(id) = self.b.destroy_particle_event(state) {
            self.level_event(id, pos, state.0 as i32);
        }
    }
    pub fn drop_resources(&mut self, state: BlockStateId, pos: BlockPos) {
        // `MovingPistonBlock.getDrops`: a moving piston's loot is the loot of
        // the block it carries.
        // shortcut: the carried block's `spawnAfterBreak` experience comes with
        // it (vanilla spawns it for the moving piston, which gives none);
        // upgrade when a drop harness covers a moving piston.
        let Some(state) =
            super::pistons::dropped_state(self.b, &self.ticks.moving_pistons, state, pos)
        else {
            return;
        };
        if self.level.game_rules().block_drops {
            self.emit(LevelEvent::DropResources { pos, state });
        }
    }
    /// `Block.updateOrDestroy`. A shape update that yields air destroys the block only on a server
    /// (`!level.isClientSide()`): a client's level keeps it, so a predicted break or a piston
    /// landing on the client never takes the neighbours that can't survive it; the server's
    /// updates do.
    pub(crate) fn update_or_destroy(
        &mut self,
        old: BlockStateId,
        new: BlockStateId,
        pos: BlockPos,
        update_flags: i32,
        limit: i32,
    ) {
        if new != old {
            if self.b.is_air(new) {
                if !self.level.is_client_side() {
                    self.destroy_block(
                        pos,
                        update_flags & flags::UPDATE_SUPPRESS_DROPS == 0,
                        limit,
                    );
                }
            } else {
                self.set_block_limit(
                    pos,
                    new,
                    update_flags & !flags::UPDATE_SUPPRESS_DROPS,
                    limit,
                );
            }
        }
    }
    /// `Block.updateFromNeighbourShapes`.
    pub fn update_from_neighbour_shapes(
        &mut self,
        state: BlockStateId,
        pos: BlockPos,
    ) -> BlockStateId {
        let mut new = state;
        for direction in UPDATE_SHAPE_ORDER {
            let neighbour = rel(pos, direction);
            let neighbour_state = self.state(neighbour);
            new = self.update_shape(new, pos, direction, neighbour, neighbour_state);
        }
        new
    }
    /// `BlockStateBase.updateNeighbourShapes`.
    pub fn update_neighbour_shapes(
        &mut self,
        state: BlockStateId,
        pos: BlockPos,
        update_flags: i32,
        limit: i32,
    ) {
        for direction in UPDATE_SHAPE_ORDER {
            let neighbour = rel(pos, direction);
            self.neighbor_shape_changed(
                direction.opposite(),
                neighbour,
                pos,
                state,
                update_flags,
                limit,
            );
        }
    }

    // ---- neighbour updater ----
    pub fn update_neighbors_at(&mut self, pos: BlockPos, block: BlockId) {
        // Mods are asked here and in the skipping variant, but not in the
        // oriented one.
        if self.level.neighbor_notify(pos, None) {
            return;
        }
        let orientation = self.initial_orientation(None, None);
        self.update_neighbors_at_oriented(pos, block, orientation);
    }
    pub(crate) fn update_neighbors_at_oriented(
        &mut self,
        pos: BlockPos,
        block: BlockId,
        orientation: Option<Orientation>,
    ) {
        if let Some(placement) = &mut self.ticks.placement {
            placement.push(super::ticks::PlacementOperation::Effect(
                super::ticks::PlacementEffect::Neighbors(pos, block, orientation),
            ));
            return;
        }
        self.add_and_run(Update::Multi {
            source: pos,
            block,
            orientation,
            skip: None,
            index: 0,
        });
    }
    pub(crate) fn update_neighbors_at_except(
        &mut self,
        pos: BlockPos,
        block: BlockId,
        skip: Direction,
    ) {
        let orientation = self.initial_orientation(None, None);
        self.update_neighbors_at_except_oriented(pos, block, skip, orientation);
    }
    pub(crate) fn update_neighbors_at_except_oriented(
        &mut self,
        pos: BlockPos,
        block: BlockId,
        skip: Direction,
        orientation: Option<Orientation>,
    ) {
        if self.level.neighbor_notify(pos, Some(skip)) {
            return;
        }
        let index = usize::from(UPDATE_ORDER[0] == skip);
        self.add_and_run(Update::Multi {
            source: pos,
            block,
            orientation,
            skip: Some(skip),
            index,
        });
    }
    pub fn neighbor_changed_at(&mut self, pos: BlockPos, block: BlockId) {
        self.neighbor_changed_at_oriented(pos, block, None);
    }
    pub(crate) fn neighbor_changed_at_oriented(
        &mut self,
        pos: BlockPos,
        block: BlockId,
        orientation: Option<Orientation>,
    ) {
        self.add_and_run(Update::Simple {
            pos,
            block,
            orientation,
        });
    }
    pub(crate) fn neighbor_changed_full(
        &mut self,
        state: BlockStateId,
        pos: BlockPos,
        block: BlockId,
        moved: bool,
    ) {
        self.neighbor_changed_full_oriented(state, pos, block, None, moved);
    }
    pub(crate) fn neighbor_changed_full_oriented(
        &mut self,
        state: BlockStateId,
        pos: BlockPos,
        block: BlockId,
        orientation: Option<Orientation>,
        moved: bool,
    ) {
        self.add_and_run(Update::Full {
            state,
            pos,
            block,
            orientation,
            moved,
        });
    }
    pub(crate) fn neighbor_shape_changed(
        &mut self,
        direction: Direction,
        pos: BlockPos,
        neighbor_pos: BlockPos,
        neighbor_state: BlockStateId,
        update_flags: i32,
        limit: i32,
    ) {
        self.add_and_run(Update::Shape {
            direction,
            neighbor_state,
            pos,
            neighbor_pos,
            flags: update_flags,
            limit,
        });
    }
    fn add_and_run(&mut self, update: Update) {
        let updater = &mut self.ticks.updater;
        let running = updater.count > 0;
        let too_many = updater.count >= MAX_CHAINED_NEIGHBOR_UPDATES;
        updater.count += 1;
        if !too_many {
            if running {
                updater.added.push(update);
            } else {
                updater.stack.push(update);
            }
        }
        if !running {
            // One run is one cascade; the wire cache lives exactly as long.
            self.ticks.wire_graph.begin();
            self.run_updates();
            self.ticks.wire_graph.end();
        }
    }
    fn run_updates(&mut self) {
        loop {
            let updater = &mut self.ticks.updater;
            if updater.stack.is_empty() && updater.added.is_empty() {
                break;
            }
            while let Some(update) = updater.added.pop() {
                updater.stack.push(update);
            }
            while let Some(top) = self.ticks.updater.stack.last_mut() {
                let (step, more) = top.next(self.level);
                self.execute(step);
                if !more {
                    self.ticks.updater.stack.pop();
                    break;
                }
                if !self.ticks.updater.added.is_empty() {
                    break;
                }
            }
        }
        while let Some((pos, old, new)) = self.ticks.updater.notices.pop_front() {
            self.level.observe_block_state_change(pos, old, new);
        }
        let updater = &mut self.ticks.updater;
        updater.stack.clear();
        updater.added.clear();
        updater.count = 0;
    }
    fn execute(&mut self, step: Step) {
        match step {
            Step::Shape {
                direction,
                neighbor_state,
                pos,
                neighbor_pos,
                flags: update_flags,
                limit,
            } => {
                let current = self.state(pos);
                if update_flags & flags::UPDATE_SKIP_SHAPE_UPDATE_ON_WIRE == 0
                    || !self.b.table.is(current, self.b.named.redstone_wire)
                {
                    let new =
                        self.update_shape(current, pos, direction, neighbor_pos, neighbor_state);
                    self.update_or_destroy(current, new, pos, update_flags, limit);
                }
            }
            Step::Neighbor {
                state,
                pos,
                block,
                orientation,
                moved,
            } => {
                let state = state.unwrap_or_else(|| self.state(pos));
                self.neighbor_changed_oriented(state, pos, block, orientation, moved);
            }
        }
    }
    /// `Level.updateNeighbourForOutputSignal`.
    pub fn update_neighbour_for_output_signal(&mut self, pos: BlockPos, block: BlockId) {
        for direction in super::update::HORIZONTAL {
            let mut relative = rel(pos, direction);
            if !self.level.is_loaded(relative) {
                continue;
            }
            let mut state = self.state(relative);
            if self.b.table.is(state, self.b.named.comparator) {
                self.neighbor_changed_full(state, relative, block, false);
            }
            self.level
                .observe_block_entity_neighbor(relative, state, pos);
            if !self.b.table.is(state, self.b.named.comparator)
                && self.is_redstone_conductor(state, relative)
            {
                relative = rel(relative, direction);
                state = self.state(relative);
                if self.b.table.is(state, self.b.named.comparator) {
                    self.neighbor_changed_full(state, relative, block, false);
                }
                if self.level.receives_weak_changes(relative, state) {
                    self.level
                        .observe_block_entity_neighbor(relative, state, pos);
                }
            }
        }
    }
}

impl<L: super::signal_access::SignalAccess + ?Sized> Signals<'_, L> {
    pub fn state(&self, pos: BlockPos) -> BlockStateId {
        self.level.block_state(pos)
    }
}

/// `Sim` reads these through its [`Signals`], so there is one implementation of each.
impl<L: LevelAccess + ?Sized> Sim<'_, L> {
    pub fn state(&self, pos: BlockPos) -> BlockStateId {
        self.signals().state(pos)
    }
}
