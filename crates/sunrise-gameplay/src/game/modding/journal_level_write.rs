//! A level's writes during a transaction, entered for the host's lifetime; updates, ticks and effects publish at the root commit.
use crate::game::ServerGame;
use crate::game::server_side::levels::LevelId;
use mod_api::{
    AttachmentBatch, AttachmentStore, BlockEntityRef, BlockKey, BlockPos, BlockSide, BlockState,
    BlockUpdateFlags, Compound, Direction, FeatureFlags, FluidState, ItemStackView, LevelHost,
    LevelRandomHost, LevelRef, LevelTicksHost, LevelWriteHost, LightLayer, PartStateError,
    ParticleOptions, RandomDraw, SoundSource, Tags,
};
use sunrise_core::random::RandomSource;
use sunrise_gameplay_common::game::api_values::{TryIntoApi, TryIntoEngine};
use sunrise_gameplay_common::game::creatures::NativeSound;
use sunrise_gameplay_common::game::journal_level_effects::PendingWrite;
use sunrise_gameplay_common::game::native_hooks::SharedGameExt1 as _;
use sunrise_gameplay_common::game::native_level_signals::ReadLevel;
use sunrise_gameplay_common::game::spill_common::EntityTeleport;
use sunrise_gameplay_common::game::transactions::{After, LevelKey};
use sunrise_sim::lan::server_effects::ServerQueuedParticle;
use sunrise_world::{
    fluid::FluidKind,
    level::{FluidWrite, LevelAccess as _, flags},
    registry::BlockStateId,
};

pub struct JournalLevelWrite<'g, 'a> {
    at: crate::game::server_side::ServerAt<'g, 'a>,
    level: LevelRef,
}

impl<'g, 'a> JournalLevelWrite<'g, 'a> {
    pub fn new(
        lp: &'g mut crate::game::server_side::ServerTurn,
        game: &'g mut crate::game::ServerGame<'a>,
        level: LevelRef,
    ) -> Option<Self> {
        (game.handle_dim(lp, level) == Ok(lp.common.lv.dim()) && game.has_open_transaction())
            .then_some(Self {
                at: crate::game::server_side::ServerAt {
                    g: game,
                    lp: &mut *lp,
                },
                level,
            })
    }

    /// Runs `f` on a host of `level` entered for the call, parked or not; None with no transaction open or a stale handle.
    pub fn open<R>(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &mut crate::game::ServerGame<'a>,
        level: LevelRef,
        f: impl FnOnce(&mut JournalLevelWrite<'_, 'a>) -> R,
    ) -> Option<R> {
        if !game.has_open_transaction() {
            return None;
        }
        game.in_handle_level(lp, level, (), (), |game, lp| {
            let mut host = JournalLevelWrite::new(lp, game, level).ok_or(())?;
            Ok(f(&mut host))
        })
        .ok()
    }

    fn read(&self) -> ReadLevel<'_, 'a, ServerGame<'a>> {
        ReadLevel::new(
            &*self.at.lp,
            &*self.at.g,
            self.level,
            &self.at.lp.common.lv.world,
        )
    }

    pub(in crate::game::server_side) fn write_block(
        &mut self,
        pos: [i32; 3],
        state: BlockStateId,
        flags: i32,
    ) -> bool {
        let old = self.at.lp.common.lv.world.block(pos[0], pos[1], pos[2]);
        self.can_replace_block(pos, old, state) && self.replace_block(pos, old, state, flags)
    }

    fn can_replace_block(&self, pos: [i32; 3], old: BlockStateId, state: BlockStateId) -> bool {
        let [x, y, z] = pos;
        old != state
            && !self.at.g.server.world_debug
            && (-30_000_000..30_000_000).contains(&x)
            && (-30_000_000..30_000_000).contains(&z)
            && self.at.lp.common.lv.world.shape.contains_y(y)
            && self
                .at
                .lp
                .common
                .lv
                .world
                .chunks
                .get(&(x >> 4, z >> 4))
                .is_some_and(|chunk| chunk.section_index(y).is_some())
            && !self.at.lp.common.lv.world.carrier_fences.locks_cell(&pos)
            && self.at.g.pack.assets.registry.state(state).is_some()
    }

    fn replace_block(
        &mut self,
        pos: [i32; 3],
        old: BlockStateId,
        state: BlockStateId,
        flags: i32,
    ) -> bool {
        if !self
            .at
            .g
            .journal_set_block_flags(&mut *self.at.lp, pos, state, flags, true)
        {
            return false;
        }
        let [x, y, z] = pos;
        let key = (x, y, z);
        let replaces_entity = !self.at.g.res.behaviours().keeps_block_entity(old, state);
        if replaces_entity && self.at.lp.common.lv.world.block_entities.contains_key(&key) {
            self.at.g.journal_block_replacement(&mut *self.at.lp, key);
        }
        if self
            .at
            .g
            .captures_placement(LevelKey::of(&self.at.lp.common.lv))
            && !self.at.lp.common.lv.world.block_entities.contains_key(&key)
        {
            self.at.g.ensure_stateful_entity_table(&mut *self.at.lp);
            let entity = self
                .at
                .g
                .with_placement_preview_level(&mut *self.at.lp, |_, level, _| {
                    level.new_block_entity_for_state(state)
                });
            self.at
                .g
                .journal_stage_block_entity(&mut *self.at.lp, key, entity);
        } else if replaces_entity {
            self.at.g.ensure_stateful_entity_table(&mut *self.at.lp);
            let stateful = (self.at.lp.common.lv.world.block_entities).stateful_entity(state.0);
            let entity = self
                .at
                .g
                .new_block_entity_for_state(&mut *self.at.lp, state);
            if stateful || entity.is_some() {
                self.at
                    .g
                    .journal_stage_block_entity(&mut *self.at.lp, key, entity);
            }
        }
        true
    }

    /// `Level.destroyBlock` in this level's journal. Resolve the loot and experience while
    /// the old state and block entity are still visible; publication follows vanilla order.
    pub(in crate::game::server_side) fn destroy_block(
        &mut self,
        pos: [i32; 3],
        drop: bool,
        tool: Option<&sunrise_items::items::ItemStack>,
        breaker: Option<mod_api::EntityRef>,
        collect: bool,
    ) -> Option<Vec<sunrise_items::items::ItemStack>> {
        let [x, y, z] = pos;
        let old = self.at.lp.common.lv.world.block(x, y, z);
        let behaviours = self.at.g.res.behaviours();
        let replacement = behaviours.legacy_block(behaviours.fluid(old));
        if behaviours.is_air(old) || !self.can_replace_block(pos, old, replacement) {
            return None;
        }
        if let Some(id) = behaviours.destroy_particle_event(old) {
            let level = self.at.lp.common.lv.dim();
            self.queue(PendingWrite::Event {
                level,
                id,
                pos,
                data: old.0 as i32,
            });
        }
        let collected = if drop {
            self.drop_resources(pos, old, tool, breaker, collect)
        } else {
            Vec::new()
        };
        // Only storage (not listeners) is touched by this already-validated write.
        if !self.replace_block(pos, old, replacement, flags::UPDATE_ALL) {
            return None;
        }
        self.at.g.after_commit(
            &mut *self.at.lp,
            After::DestroyBlockGameEvent {
                pos,
                state: old,
                breaker,
            },
        );
        Some(collected)
    }

    /// `Block.dropResources` of `old` at `pos` inside the transaction, the block left as it
    /// is: the loot is rolled against the block now, and its item entities and experience
    /// spawn at commit. Nothing under `doTileDrops` false. With `collect`, the stacks come
    /// back instead of spawning.
    pub(in crate::game::server_side) fn drop_resources(
        &mut self,
        pos: [i32; 3],
        old: BlockStateId,
        tool: Option<&sunrise_items::items::ItemStack>,
        breaker: Option<mod_api::EntityRef>,
        collect: bool,
    ) -> Vec<sunrise_items::items::ItemStack> {
        let [x, y, z] = pos;
        let mut collected = Vec::new();
        if self.at.g.level_rules().block_drops {
            self.at.g.journal_block_loot_random(&mut *self.at.lp);
            // First access to container loot can fill the inventory and consume its loot table.
            let key = (x, y, z);
            if self.at.lp.common.lv.world.block_entities.contains_key(&key)
                && self
                    .at
                    .lp
                    .common
                    .lv
                    .world
                    .chunks
                    .get(&(x >> 4, z >> 4))
                    .and_then(|chunk| chunk.saved.as_ref())
                    .is_some_and(|saved| saved.pending_loot.contains_key(&key))
            {
                self.at.g.journal_attachments(
                    &mut *self.at.lp,
                    sunrise_mod_runtime::attachments::Holder::BlockEntity(pos),
                );
            }
            self.at.g.ensure_stateful_entity_table(&mut *self.at.lp);
            let at = sunrise_core::position::BlockPos::new(x, y, z);
            let (kept, items, orbs) =
                self.at
                    .g
                    .with_level_access(&mut *self.at.lp, false, |b, level, ticks| {
                        let items = level.spill.spawns.len();
                        let orbs = level.spill.orbs.len();
                        level.drop_tool = Some((key, tool.cloned()));
                        level.drop_entity = breaker;
                        level.drop_breaker_at = breaker.map(|_| at);
                        level.drop_into = collect.then(Vec::new);
                        b.drop_resources(level, ticks, at, old);
                        (
                            level.drop_into.take().unwrap_or_default(),
                            level.spill.spawns.split_off(items),
                            level.spill.orbs.split_off(orbs),
                        )
                    });
            collected = kept;
            if !items.is_empty() || !orbs.is_empty() {
                self.at
                    .g
                    .after_commit(&mut *self.at.lp, After::BlockDropSpawns(items, orbs));
            }
        }
        collected
    }

    fn queue_teleport(
        &mut self,
        entity: mod_api::EntityRef,
        dimension: Option<&str>,
        pos: [f64; 3],
        rotation: Option<[f32; 2]>,
    ) -> bool {
        let epoch = Some(self.level.epoch());
        let Some(teleport) = EntityTeleport::accept(epoch, entity, dimension, pos, rotation) else {
            return false;
        };
        self.at
            .g
            .queue_hook_teleports(&mut *self.at.lp, vec![teleport]);
        true
    }

    fn queue(&mut self, write: PendingWrite) -> bool {
        self.at
            .g
            .after_commit(&mut *self.at.lp, After::LevelWrite(Box::new(write)));
        true
    }
}

macro_rules! read_level {
    ($(fn $method:ident(&self $(, $arg:ident: $ty:ty)*) $(-> $result:ty)?;)*) => {$(
        fn $method(&self $(, $arg: $ty)*) $(-> $result)? {
            self.read().$method($($arg),*)
        }
    )*};
}

impl LevelHost for JournalLevelWrite<'_, '_> {
    #[inline]
    fn block_states(&self) -> mod_api::BlockStates<'_> {
        mod_api::BlockStates::of(&self.at)
    }
    #[inline]
    fn attachment_read_scope(&self) -> mod_api::AttachmentReadScope<'_> {
        self.at.g.attachment_frame_borrow()
    }
    #[inline]
    fn dimension(&self) -> Option<mod_api::DimensionKey> {
        Some(self.level.dimension())
    }
    read_level! {
        fn block_entity(&self, pos: [i32; 3]) -> Option<BlockEntityRef>;
        fn has_item_capability(&self, pos: [i32; 3], side: Option<Direction>) -> Option<bool>;
        fn has_energy_capability(&self, pos: [i32; 3], side: Option<Direction>) -> Option<bool>;
        fn container_size(&self, at: BlockSide) -> Option<usize>;
        fn lend_container_stack(&self, at: BlockSide, slot: usize, read: &mut dyn for<'a> FnMut(ItemStackView<'a>));
        fn block_entity_part_snapshot(&self, entity: BlockEntityRef, namespace: &str, name: &str) -> Result<AttachmentBatch, PartStateError>;
        fn block_entity_part_holder(&self, entity: BlockEntityRef) -> Result<mod_api::Holder, PartStateError>;
        fn block_state(&self, pos: [i32; 3]) -> Option<BlockState>;
        fn block_state_id(&self, name: &str) -> Option<BlockState>;
        fn block_state_default(&self, block: BlockKey) -> Option<BlockState>;
        fn state_string(&self, state: BlockState) -> Option<String>;
        fn min_y(&self) -> i32;
        fn height(&self) -> i32;
        fn fluid_state(&self, pos: [i32; 3]) -> Option<FluidState>;
        fn state_with_property(&self, state: BlockState, key: &str, value: &str) -> Option<BlockState>;
        fn brightness(&self, layer: LightLayer, pos: [i32; 3]) -> i32;
        fn raw_brightness(&self, pos: [i32; 3], sky_darken: i32) -> i32;
        fn is_loaded(&self, pos: [i32; 3]) -> bool;
        fn is_raining_at(&self, pos: [i32; 3]) -> bool;
        fn is_raining(&self) -> Option<bool>;
        fn sky_darken(&self) -> Option<i32>;
        fn game_time(&self) -> Option<i64>;
        fn enabled_features(&self) -> FeatureFlags;
    }
    #[inline]
    fn state_block(&self, state: BlockState) -> Option<&str> {
        self.at
            .g
            .pack
            .assets
            .registry
            .state(state.try_into_engine(&()).ok()?)
            .map(|state| &*state.name)
    }
    #[inline]
    fn tags(&self) -> &dyn Tags {
        &self.at
    }
    #[inline]
    fn block_entity_data(&self, entity: BlockEntityRef) -> Option<Compound> {
        self.at.g.block_entity_data(&*self.at.lp, entity)
    }
    #[inline]
    fn signal(&self, pos: [i32; 3], direction: Direction) -> Option<i32> {
        self.at
            .g
            .level_signal(&*self.at.lp, self.level, pos, direction)
    }
    #[inline]
    fn direct_signal(&self, pos: [i32; 3], direction: Direction) -> Option<i32> {
        self.at
            .g
            .level_direct_signal(&*self.at.lp, self.level, pos, direction)
    }
    #[inline]
    fn direct_signal_to(&self, pos: [i32; 3]) -> Option<i32> {
        self.at
            .g
            .level_direct_signal_to(&*self.at.lp, self.level, pos)
    }
    #[inline]
    fn best_neighbor_signal(&self, pos: [i32; 3]) -> Option<i32> {
        self.at
            .g
            .level_best_neighbor_signal(&*self.at.lp, self.level, pos)
    }
    #[inline]
    fn has_neighbor_signal(&self, pos: [i32; 3]) -> Option<bool> {
        Some(
            self.at
                .g
                .level_has_neighbor_signal(&*self.at.lp, self.level, pos),
        )
    }
    #[inline]
    fn collision_shape(&self, pos: [i32; 3]) -> Option<mod_api::VoxelShape> {
        self.is_loaded(pos).then(|| {
            let [x, y, z] = pos;
            mod_api::__private::voxel_shape_from_core(super::native_state_shapes::collision_shape(
                self.at.g.collision,
                &self.at.lp.common.lv.world,
                self.at.lp.common.lv.world.block(x, y, z),
                pos,
            ))
        })
    }
}

impl LevelRandomHost for JournalLevelWrite<'_, '_> {
    #[inline]
    fn container_signal(&mut self, pos: [i32; 3]) -> Option<i32> {
        self.is_loaded(pos).then(|| {
            self.at
                .g
                .stored_container_signal(&*self.at.lp, (pos[0], pos[1], pos[2]))
        })
    }
    #[inline]
    fn attachments(&mut self) -> &mut dyn AttachmentStore {
        &mut self.at
    }
    #[inline]
    fn lend_random(&mut self, draw: RandomDraw<'_>) {
        self.at.g.journal_level_random(&mut *self.at.lp);
        sunrise_gameplay_common::game::api_values::with_live_level_random(
            self.at.lp.common.lv.world.random.get_mut(),
            draw,
        );
    }
}

impl LevelTicksHost for JournalLevelWrite<'_, '_> {
    #[inline]
    fn schedule_block_tick(&mut self, pos: [i32; 3], block: BlockKey, delay: i32) -> bool {
        self.schedule_block_tick_with_priority(pos, block, delay, mod_api::TickPriority::Normal)
    }
    #[inline]
    fn schedule_fluid_tick(&mut self, pos: [i32; 3], fluid: &str, delay: i32) -> bool {
        self.schedule_fluid_tick_with_priority(pos, fluid, delay, mod_api::TickPriority::Normal)
    }
    /// `scheduleTick(pos, block, delay, priority)`, queued when the transaction commits; the
    /// delay counts from the commit. False for a chunk with no tick container.
    fn schedule_block_tick_with_priority(
        &mut self,
        [x, y, z]: [i32; 3],
        block: BlockKey,
        delay: i32,
        priority: mod_api::TickPriority,
    ) -> bool {
        let pos = BlockPos::new(x, y, z);
        let Some(block) = sunrise_gameplay_common::game::api_values::behavior_block(
            block,
            self.at.g.res.behaviours(),
        ) else {
            return false;
        };
        let Some(level) = super::Dim::try_from_id(self.level.dimension_id()) else {
            return false;
        };
        let priority = sunrise_gameplay_common::game::api_values::engine_tick_priority(priority);
        self.at
            .lp
            .common
            .lv
            .block_ticks
            .blocks
            .chunk(pos.chunk())
            .is_some()
            && self.queue(PendingWrite::BlockTick(level, pos, block, delay, priority))
    }
    /// `scheduleTick(pos, fluid, delay, priority)`, queued when the transaction commits.
    fn schedule_fluid_tick_with_priority(
        &mut self,
        pos: [i32; 3],
        fluid: &str,
        delay: i32,
        priority: mod_api::TickPriority,
    ) -> bool {
        FluidKind::from_name(fluid)
            .is_some_and(|fluid| self.schedule_fluid_kind_tick(pos, fluid, delay, priority))
    }
}

impl JournalLevelWrite<'_, '_> {
    /// `scheduleTick(pos, fluid, delay, priority)` of an engine fluid, queued when the transaction
    /// commits; the delay counts from the commit. False for a chunk with no tick container.
    pub(super) fn schedule_fluid_kind_tick(
        &mut self,
        [x, y, z]: [i32; 3],
        fluid: FluidKind,
        delay: i32,
        priority: mod_api::TickPriority,
    ) -> bool {
        let pos = BlockPos::new(x, y, z);
        let Some(level) = super::Dim::try_from_id(self.level.dimension_id()) else {
            return false;
        };
        let priority = sunrise_gameplay_common::game::api_values::engine_tick_priority(priority);
        self.at
            .lp
            .common
            .lv
            .block_ticks
            .fluids
            .chunk(pos.chunk())
            .is_some()
            && self.queue(PendingWrite::FluidTick(level, pos, fluid, delay, priority))
    }
}

impl LevelWriteHost for JournalLevelWrite<'_, '_> {
    #[inline]
    fn game_event(
        &mut self,
        event: &str,
        at: [f64; 3],
        context: mod_api::GameEventContext,
    ) -> bool {
        self.at
            .g
            .level_game_event(&mut *self.at.lp, self.level, event, at, context)
    }

    #[inline]
    fn destroy_block(&mut self, pos: [i32; 3], drop: bool) -> bool {
        JournalLevelWrite::destroy_block(self, pos, drop, None, None, false).is_some()
    }

    #[inline]
    fn visit_entities_in(
        &self,
        min: [f64; 3],
        max: [f64; 3],
        visit: &mut dyn FnMut(mod_api::EntityRef) -> core::ops::ControlFlow<()>,
    ) -> Result<core::ops::ControlFlow<()>, mod_api::LevelReadError> {
        self.at
            .g
            .server_level_visit_entities_in(&*self.at.lp, self.level, min, max, visit)
    }

    #[inline]
    fn entity_teleport_to(
        &mut self,
        entity: mod_api::EntityRef,
        pos: [f64; 3],
        rotation: Option<[f32; 2]>,
    ) -> bool {
        self.queue_teleport(entity, None, pos, rotation)
    }

    #[inline]
    fn entity_teleport_to_level(
        &mut self,
        entity: mod_api::EntityRef,
        dimension: &str,
        pos: [f64; 3],
        rotation: Option<[f32; 2]>,
    ) -> bool {
        self.queue_teleport(entity, Some(dimension), pos, rotation)
    }

    #[inline]
    fn set_block(&mut self, pos: [i32; 3], state: BlockState, flags: BlockUpdateFlags) -> bool {
        state
            .try_into_engine(&())
            .is_ok_and(|state| self.write_block(pos, state, flags.bits()))
    }
    #[inline]
    fn remove_block(&mut self, pos: [i32; 3], moved: bool) -> bool {
        if !self.is_loaded(pos) {
            return false;
        }
        let (replacement, flags) = self.at.g.level_removal_write(&mut *self.at.lp, pos, moved);
        self.write_block(pos, replacement, flags)
    }
    #[inline]
    fn set_block_property(
        &mut self,
        pos: [i32; 3],
        key: &str,
        value: &str,
        flags: BlockUpdateFlags,
    ) -> bool {
        let [x, y, z] = pos;
        sunrise_gameplay_common::game::native_hooks::with_property(
            self.at.g.pack.assets.registry,
            self.at.lp.common.lv.world.block(x, y, z),
            key,
            value,
        )
        .is_some_and(|state| self.write_block(pos, state, flags.bits()))
    }
    /// Queues the specified sound for the root commit without running any sound hook.
    #[inline]
    fn play_sound(
        &mut self,
        sound: &str,
        at: [f64; 3],
        source: SoundSource,
        volume: f32,
        pitch: f32,
    ) -> bool {
        if self.at.g.server.lan.is_none()
            || !sunrise_gameplay_common::game::native_hooks::sound_id(sound)
        {
            return false;
        }
        self.queue(PendingWrite::Sound {
            sound: NativeSound {
                dimension: self.level.dimension_id(),
                sound: sound.to_owned(),
                inline_range: None,
                at,
                source: source.index() as i32,
                volume,
                pitch,
                seed: 0,
                except: None,
                entity: None,
                skip_hooks: true,
            },
            seed: None,
        })
    }
    #[inline]
    fn send_particles(
        &mut self,
        options: &ParticleOptions,
        state: Option<BlockState>,
        at: [f64; 3],
        spread: [f64; 3],
        speed: f64,
        count: i32,
    ) -> bool {
        let (Ok(options), Ok(state)) = (
            options.try_into_engine(GameItems::items(&*self.at.g)),
            state.try_into_engine(&()),
        ) else {
            return false;
        };
        let registry = self.at.g.pack.assets.registry;
        if !sunrise_gameplay_common::game::native_hooks::mod_particles_ok(
            &options,
            state,
            |id| registry.state(id).is_some(),
            std::slice::from_ref(&at),
            spread,
            speed,
        ) {
            return false;
        }
        let Some(particle) =
            sunrise_gameplay_common::game::lan_particle_data::server_particle_from_options(
                &options, state,
            )
        else {
            return false;
        };
        self.queue(PendingWrite::Particles(ServerQueuedParticle {
            dimension: self.level.dimension_id(),
            particle,
            at,
            spread,
            speed: [speed; 3],
            count,
            randomization: 0,
            except: None,
        }))
    }
    #[inline]
    fn level_event(&mut self, id: i32, pos: [i32; 3], data: i32) -> bool {
        let Some(level) = super::Dim::try_from_id(self.level.dimension_id()) else {
            return false;
        };
        sunrise_gameplay_common::game::mod_api_host::level_event_data_ok(
            id,
            data,
            self.at.g.res.facts().states.len(),
        ) && self.queue(PendingWrite::Event {
            level,
            id,
            pos,
            data,
        })
    }
    /// Reads the live block, which already holds this transaction's earlier writes.
    #[inline]
    fn is_valid_bonemeal_target(&mut self, pos: [i32; 3]) -> bool {
        self.is_loaded(pos)
            && self
                .at
                .g
                .with_level_access(&mut *self.at.lp, false, |b, level, _| {
                    let at = sunrise_core::position::BlockPos::new(pos[0], pos[1], pos[2]);
                    b.is_valid_bonemeal_target(level, at, false).is_valid()
                })
    }
    /// Refused inside a transaction, as `LevelRef::bone_meal` is: the growth writes the level directly, outside the journal.
    #[inline]
    fn perform_bonemeal(&mut self, _pos: [i32; 3]) -> bool {
        false
    }
    /// Queues `Block.pushEntitiesUp` for the root commit: it runs there, after the block write
    /// that follows has been journalled and applied to the level, and an abort discards it.
    #[inline]
    fn push_entities_up(
        &mut self,
        pos: [i32; 3],
        old_state: BlockState,
        new_state: BlockState,
    ) -> bool {
        let (Ok(old), Ok(new)): (Result<BlockStateId, _>, Result<BlockStateId, _>) = (
            old_state.try_into_engine(&()),
            new_state.try_into_engine(&()),
        ) else {
            return false;
        };
        let Some(level) = super::Dim::try_from_id(self.level.dimension_id()) else {
            return false;
        };
        self.is_loaded(pos)
            && self.at.g.pack.assets.registry.state(old).is_some()
            && self.at.g.pack.assets.registry.state(new).is_some()
            && self.queue(PendingWrite::PushEntitiesUp {
                level,
                pos,
                old,
                new,
            })
    }
}

impl ServerGame<'_> {
    pub(in crate::game::server_side) fn level_removal_write(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: [i32; 3],
        moved: bool,
    ) -> (BlockStateId, i32) {
        let [x, y, z] = pos;
        let at = BlockPos::new(x, y, z);
        let state = lp.common.lv.world.block(x, y, z);
        let replacement = self.with_level(lp, |b, level, _| {
            level.adjust_remove_block(at, state, moved, b.legacy_block(b.fluid(state)))
        });
        let flags = flags::UPDATE_ALL
            | if moved {
                flags::UPDATE_MOVE_BY_PISTON
            } else {
                0
            };
        (replacement, flags)
    }

    /// Queues an effect at once, or defers its delivery to the root commit while a transaction is open, so an abort never publishes it; a tracked store entity's event instead journals into its tracker stream at emission. A transactional sound's `play_level_sound_at_*` hooks run here, in the entered level.
    pub(in crate::game::server_side) fn emit_level_effect(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        write: PendingWrite,
    ) {
        if let PendingWrite::EntityEvent {
            level,
            entity_id,
            event,
            ..
        } = &write
            && *level == lp.common.lv.dim()
            && self.route_tracked_entity_event(lp, *entity_id, *event)
        {
            return;
        }
        if self.has_open_transaction() {
            let write = match write {
                PendingWrite::Sound { sound, seed } => match self.resolve_native_sound(lp, sound) {
                    Some(resolved) => PendingWrite::Sound {
                        sound: resolved,
                        seed,
                    },
                    None => return,
                },
                other => other,
            };
            self.after_commit(
                lp,
                sunrise_gameplay_common::game::transactions::After::LevelWrite(Box::new(write)),
            );
            return;
        }
        self.publish_level_effect(lp, write, false);
    }

    pub(in crate::game) fn commit_level_write(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        write: PendingWrite,
    ) {
        self.publish_level_effect(lp, write, true);
    }

    /// Shared publication path for immediate calls (`deliver_now = false`) and pure root-commit
    /// replay (`deliver_now = true`). When `deliver_now` is true, each effect replays in its
    /// recorded `Dim` and writes packets directly in journal order without running mod callbacks
    /// or draining unrelated queued effects.
    fn publish_level_effect(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        write: PendingWrite,
        deliver_now: bool,
    ) {
        let game_time = self.common.level_data.game_time;
        match write {
            PendingWrite::BlockTick(level, pos, block, delay, priority) => {
                if LevelId::loaded(lp, self, level).is_some()
                    && let Some(parts) = self.server.levels.0.parts_mut(lp, level)
                {
                    parts
                        .common
                        .block_ticks
                        .schedule_block(game_time, pos, block, delay, priority);
                }
            }
            PendingWrite::FluidTick(level, pos, fluid, delay, priority) => {
                if LevelId::loaded(lp, self, level).is_some()
                    && let Some(parts) = self.server.levels.0.parts_mut(lp, level)
                {
                    parts
                        .common
                        .block_ticks
                        .schedule_fluid_with_priority(game_time, pos, fluid, delay, priority);
                }
            }
            PendingWrite::Sound { mut sound, seed } => {
                // The network's sound seed advances only for a published sound, and not for one
                // whose caller gave its seed.
                if let Some(host) = &self.server.lan {
                    sound.seed = seed.unwrap_or_else(|| host.hub.next_sound_seed());
                    if deliver_now {
                        self.send_resolved_native_sound(&sound, lp);
                    } else if self.common.creatures.asking_level_sound {
                        if let Some(resolved) = self.resolve_native_sound(lp, sound) {
                            self.send_resolved_native_sound(&resolved, lp);
                        }
                    } else {
                        self.server.pending_native_sounds.push(sound);
                    }
                }
            }
            PendingWrite::Particles(particles) => {
                if deliver_now {
                    self.server_send_particles(particles, lp);
                } else {
                    self.server.pending_particles.push(particles);
                }
            }
            PendingWrite::Event {
                level,
                id,
                pos,
                data,
            } => {
                if let Some(level_id) = LevelId::loaded(lp, self, level) {
                    let _ = self.run_in_level(lp, level_id, |game, lp| {
                        if deliver_now {
                            game.deliver_level_event(lp, id, pos, data);
                        } else {
                            game.server_level_event_at(lp, id, pos, data);
                        }
                    });
                }
            }
            PendingWrite::GlobalEvent {
                level,
                id,
                pos,
                data,
            } => {
                if let Some(level_id) = LevelId::loaded(lp, self, level) {
                    let _ = self.run_in_level(lp, level_id, |game, lp| {
                        if deliver_now {
                            game.deliver_global_level_event(lp, id, pos, data);
                        } else {
                            game.global_level_event(lp, id, pos, data);
                        }
                    });
                }
            }
            PendingWrite::BlockEvent { level, event } => {
                if let Some(level_id) = LevelId::loaded(lp, self, level) {
                    let _ = self.run_in_level(lp, level_id, |_game, lp| {
                        lp.common.lv.block_ticks.queue_block_event(event);
                    });
                }
            }
            PendingWrite::PushEntitiesUp {
                level,
                pos,
                old,
                new,
            } => {
                if let Some(level_id) = LevelId::loaded(lp, self, level) {
                    let _ = self.run_in_level(lp, level_id, |game, lp| {
                        game.push_entities_up(
                            lp,
                            sunrise_core::position::BlockPos::new(pos[0], pos[1], pos[2]),
                            old,
                            new,
                            |_, _| true,
                        );
                    });
                }
            }
            PendingWrite::GameEvent {
                level,
                event,
                at,
                context,
                cause,
                player,
            } => {
                if let Some(level_id) = LevelId::loaded(lp, self, level) {
                    let _ = self.run_in_level(lp, level_id, |game, lp| {
                        game.post_deferred_game_event(lp, event, at, context, cause, player);
                    });
                }
            }
            PendingWrite::EntityEvent {
                level,
                entity_id,
                event,
                at,
            } => {
                if let Some(level_id) = LevelId::loaded(lp, self, level) {
                    let _ = self.run_in_level(lp, level_id, |game, lp| {
                        if deliver_now {
                            game.deliver_entity_event(lp, entity_id, event, at);
                        } else {
                            game.lan_entity_event(lp, entity_id, event, at);
                        }
                    });
                }
            }
            PendingWrite::PlayerSound {
                level,
                player,
                body,
                window,
                sound,
                at,
                source,
                volume,
                pitch,
            } => {
                if let Some(level_id) = LevelId::loaded(lp, self, level) {
                    let _ = self.run_in_level(lp, level_id, |game, lp| {
                        let Some(target) = game.native_player_sound_target(lp, player) else {
                            return;
                        };
                        if game.native_player_sound_guards(lp, player, target)
                            != Some((body, window))
                        {
                            return;
                        }
                        let seed = lp.common.lv.world.random.get_mut().next_long();
                        game.deliver_player_sound(
                            lp, target, &sound, at, volume, pitch, source, seed,
                        );
                    });
                }
            }
            PendingWrite::PlayerStopSound {
                level,
                player,
                body,
                window,
                sound,
                source,
            } => {
                if let Some(level_id) = LevelId::loaded(lp, self, level) {
                    let _ = self.run_in_level(lp, level_id, |game, lp| {
                        let Some(target) = game.native_player_sound_target(lp, player) else {
                            return;
                        };
                        if game.native_player_sound_guards(lp, player, target)
                            != Some((body, window))
                        {
                            return;
                        }
                        game.deliver_player_stop_sound(lp, target, sound.as_deref(), source);
                    });
                }
            }
        }
    }

    /// `LiquidBlockContainer.placeLiquid`: what the part writes stays in the ambient transaction
    /// whatever it answers. A panicking part's scope aborts with it.
    pub(in crate::game::server_side) fn journalled_place_liquid(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        level: LevelRef,
        write: &FluidWrite,
    ) -> Option<bool> {
        if !sunrise_gameplay_common::game::api_values::block_state::block_listens(
            mod_api::HookId::PlaceLiquid,
            write.from,
        ) || !self.native_level_write_allowed(lp, level, [write.pos.x, write.pos.y, write.pos.z])
        {
            return None;
        }
        let state = write.from.try_into_api().ok()?;
        let fluid = sunrise_gameplay_common::game::native_world_read_common::api_fluid_state(
            write.source_fluid_state(),
        )?;
        let mut answer = None;
        mod_api::dispatch_place_liquid_with(write.pos, state, fluid, &mut answer, |part, event| {
            // For a player bucket this can be the root scope; the fluid
            // utility already has an outer transaction. Unwinding aborts this
            // scope before the owner dispatcher catches a Part panic.
            self.storage_scope(lp, |game, lp, _| {
                let reply = JournalLevelWrite::new(lp, game, level)
                    .and_then(|mut host| part.place_liquid(&mut host, event));
                (reply, true)
            })
        });
        answer
    }
}

use sunrise_gameplay_common::game::tables::GameItems;

use sunrise_gameplay_common::game::transactions::TransactionsGameExt as _;

use sunrise_gameplay_common::game::GameGameExt1 as _;

use sunrise_gameplay_common::game::native_block_entity_read::NativeBlockEntityReadGameExt1 as _;
