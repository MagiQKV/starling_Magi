//! The block phases of a level's tick (`ServerLevel.tick`): `tick_blocks` runs scheduled and random ticks, `tick_block_events` the block events.
use super::*;
use sunrise_gameplay_common::game::LevelEntities;
use sunrise_gameplay_common::game::entity::Entity;
use sunrise_gameplay_common::game::native_entity_refs_common::store_family;
use sunrise_sim::store::{column::SlotColumn, family::Family};

/// Touches the box of `entity` when it triggers blocks, sweeps them and ticks in a chunk `entity_ticking` accepts.
fn touch_entity<E: Entity>(
    store: LevelEntities<'_>,
    key: sunrise_sim::store::key::EntityKey,
    entity: &E,
    entity_ticking: &impl Fn(i32, i32) -> bool,
    touch: &mut impl FnMut(Aabb),
) {
    let Some(base) = store.base(key) else {
        return;
    };
    if entity.triggers_blocks(base) && entity.sweeps_blocks_inside() {
        let at = base.position();
        if entity_ticking(at.x.floor() as i32, at.z.floor() as i32) {
            touch(entity.bounds(base));
        }
    }
}

/// Touches every entity in `column` through [`touch_entity`].
fn touch_triggering<E: Entity>(
    store: LevelEntities<'_>,
    column: &SlotColumn<E>,
    entity_ticking: &impl Fn(i32, i32) -> bool,
    touch: &mut impl FnMut(Aabb),
) {
    for (key, entity) in column.iter() {
        touch_entity(store, key, entity, entity_ticking, touch);
    }
}

impl crate::game::ServerGame<'_> {
    /// `ServerLevel.tick` up to `ServerChunkCache.tick`'s broadcast and save: scheduled ticks, random ticks in the chunks the tickets simulate.
    pub fn tick_blocks(&mut self, lp: &mut crate::game::server_side::ServerTurn) -> Result<()> {
        let mut scratch = std::mem::take(&mut self.server.tick_scratch);
        let result = self.tick_blocks_with_scratch(lp, &mut scratch);
        self.server.tick_scratch = scratch;
        result
    }
    pub(in crate::game::server_side) fn tick_blocks_with_scratch(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        scratch: &mut TickScratch,
    ) -> Result<()> {
        let mut laps = sunrise_level::spans::laps();
        // ServerChunkCache.tick: the tickets that time out.
        let world = &lp.common.lv.world;
        lp.lv
            .chunk_ticking
            .tickets
            .tick_portal(|ticket| portal_ticket_can_expire(world, ticket));
        self.sync_tick_chunks(lp);
        self.start_ticking_chunks(lp);
        laps.lap("tb_tickets");
        // Entity.checkInsideBlocks for the players, minecarts and arrows; `with_level` below adds the mobs and other entities.
        scratch.inside.clear();
        scratch.guest_boxes.clear();
        self.lan_alive_block_contact_boxes_into(lp, &mut scratch.guest_boxes);
        let store = lp.common.lv.store.view();
        let is_family = |base: &sunrise_sim::store::base::EntityBase, family: Family| {
            store_family(base.kind) == Some(family)
        };
        let boxes = lp
            .common
            .pl
            .player
            .iter()
            .filter(|_| !self.common.spectator(&lp.common))
            .map(|p| {
                let w = f64::from(p.dimensions.width) / 2.0;
                let h = f64::from(p.dimensions.height);
                (
                    [p.position.x - w, p.position.y, p.position.z - w],
                    [p.position.x + w, p.position.y + h, p.position.z + w],
                )
            })
            .chain(
                store
                    .iter_bases()
                    .filter(|(_, base)| is_family(base, Family::Cart))
                    .map(|(_, base)| {
                        let p = base.position();
                        (
                            [p.x - 0.49, p.y, p.z - 0.49],
                            [p.x + 0.49, p.y + 0.7, p.z + 0.49],
                        )
                    }),
            )
            .chain(scratch.guest_boxes.iter().copied());
        for (lo, hi) in boxes {
            for x in (lo[0] + 1e-7).floor() as i32..=(hi[0] - 1e-7).floor() as i32 {
                for y in (lo[1] + 1e-7).floor() as i32..=(hi[1] - 1e-7).floor() as i32 {
                    for z in (lo[2] + 1e-7).floor() as i32..=(hi[2] - 1e-7).floor() as i32 {
                        scratch.inside.push(BlockPos::new(x, y, z));
                    }
                }
            }
        }
        // AbstractArrow.applyEffectsFromBlocks: the blocks every arrow passed through this tick, and the ones a trident is in.
        for (key, base) in store
            .iter_bases()
            .filter(|(_, base)| is_family(base, Family::Projectile))
        {
            if let Some(p) = lp
                .common
                .lv
                .bodies
                .projectiles
                .get(key)
                .filter(|p| p.arrow.is_some())
            {
                scratch
                    .inside
                    .extend(sunrise_sim::entities::arrows::blocks_inside(
                        p.previous,
                        base.position(),
                    ));
            }
        }
        for (_, base) in store
            .iter_bases()
            .filter(|(_, base)| is_family(base, Family::Trident))
        {
            scratch
                .inside
                .extend(sunrise_sim::entities::arrows::blocks_inside(
                    base.position(),
                    base.position(),
                ));
        }
        // BigDripleafBlock.entityInside also asks whether the player stands on
        // the ground and how high its feet are: the leaves its box's feet
        // layer is inside (the host and the LAN guests).
        scratch.standing.clear();
        scratch.guest_feet.clear();
        self.lan_guest_feet_into(lp, &mut scratch.guest_feet);
        let feet = lp
            .common
            .pl
            .player
            .iter()
            .filter(|_| !self.common.spectator(&lp.common))
            .map(|p| {
                (
                    [p.position.x, p.position.y, p.position.z],
                    p.ground.on_ground,
                    f64::from(p.dimensions.width) / 2.0,
                )
            })
            .chain(
                scratch
                    .guest_feet
                    .iter()
                    .map(|&(at, on_ground)| (at, on_ground, 0.3)),
            );
        for (at, on_ground, w) in feet {
            let y = (at[1] + 1e-7).floor() as i32;
            for x in (at[0] - w + 1e-7).floor() as i32..=(at[0] + w - 1e-7).floor() as i32 {
                for z in (at[2] - w + 1e-7).floor() as i32..=(at[2] + w - 1e-7).floor() as i32 {
                    scratch
                        .standing
                        .push((BlockPos::new(x, y, z), on_ground, at[1]));
                }
            }
        }
        // ServerLevel.tick ticks only the entities in entity-ticking chunks, and
        // applyEffectsFromBlocks runs in their tick: a mob or item past the
        // simulation distance presses, burns and slows on nothing.
        let entity_ticking = self.entity_ticking_area(lp);
        let first_contact_drop = self.server.next_entity + 1;
        self.with_level(lp, |b, level, ticks| {
            // LilyPadBlock.entityInside: a boat inside a lily pad breaks it.
            scratch.boat_cells.clear();
            for bounds in level.boat_trigger_boxes() {
                let (lo, hi) = (bounds.min_position(), bounds.max_position());
                for x in (lo.x + 1e-7).floor() as i32..=(hi.x - 1e-7).floor() as i32 {
                    for y in (lo.y + 1e-7).floor() as i32..=(hi.y - 1e-7).floor() as i32 {
                        for z in (lo.z + 1e-7).floor() as i32..=(hi.z - 1e-7).floor() as i32 {
                            scratch.boat_cells.push(BlockPos::new(x, y, z));
                        }
                    }
                }
            }
            for pos in scratch.boat_cells.drain(..) {
                b.boat_inside(level, ticks, pos);
            }
            // The mobs and the other entities (items, orbs, projectiles...) too.
            scratch.touched.clear();
            let mut touch = |bounds: Aabb| {
                let (lo, hi) = (bounds.min_position(), bounds.max_position());
                for x in (lo.x + 1e-7).floor() as i32..=(hi.x - 1e-7).floor() as i32 {
                    for y in (lo.y + 1e-7).floor() as i32..=(hi.y - 1e-7).floor() as i32 {
                        for z in (lo.z + 1e-7).floor() as i32..=(hi.z - 1e-7).floor() as i32 {
                            scratch.touched.push(BlockPos::new(x, y, z));
                        }
                    }
                }
            };
            let (store, bodies) = (level.store, &mut *level.bodies);
            for (key, mob) in bodies.mobs.iter_mut() {
                let Some(synced) = store.mob_synced(key) else {
                    continue;
                };
                let entity = sunrise_sim::mobs::MobEntityMut { mob, synced };
                touch_entity(store, key, &entity, &entity_ticking, &mut touch);
            }
            touch_triggering(store, &bodies.items, &entity_ticking, &mut touch);
            touch_triggering(store, &bodies.boats, &entity_ticking, &mut touch);
            touch_triggering(store, &bodies.carts, &entity_ticking, &mut touch);
            touch_triggering(store, &bodies.armor_stands, &entity_ticking, &mut touch);
            touch_triggering(store, &bodies.tnts, &entity_ticking, &mut touch);
            touch_triggering(store, &bodies.falling, &entity_ticking, &mut touch);
            touch_triggering(store, &bodies.orbs, &entity_ticking, &mut touch);
            touch_triggering(store, &bodies.projectiles, &entity_ticking, &mut touch);
            touch_triggering(store, &bodies.rockets, &entity_ticking, &mut touch);
            touch_triggering(store, &bodies.tridents, &entity_ticking, &mut touch);
            touch_triggering(store, &bodies.general, &entity_ticking, &mut touch);
            for (key, _) in bodies.crystals.iter() {
                if let Some(bounds) = store.bounds(key) {
                    touch(bounds);
                }
            }
            for &(bounds, applies) in level.trigger_hooks {
                if applies {
                    touch(bounds);
                }
            }
            for &bounds in level.trigger_extras {
                touch(bounds);
            }
            for pos in scratch.inside.drain(..) {
                let state = level.world.block(pos.x, pos.y, pos.z);
                if b.senses_entities(state) {
                    b.entity_inside_state(level, ticks, pos, state);
                }
            }
            visit_touched_entity_inside(b, level, ticks, scratch);
            for (pos, on_ground, feet_y) in scratch.standing.drain(..) {
                b.entity_on_big_dripleaf(level, ticks, pos, on_ground, feet_y);
            }
        });
        self.server_process_level_events(lp)?;
        self.server.contact_drops = first_contact_drop..self.server.next_entity + 1;
        laps.lap("tb_entity_inside");
        // ServerLevel.tick: a Debug world runs no scheduled block or fluid ticks, and
        // ServerChunkCache.tickChunks no random ticks.
        let debug = self.server.world_debug;
        if !debug {
            self.tick_scheduled(lp)?;
        }
        // ServerLevel.tick runs DistanceManager.runAllUpdates after scheduled ticks and before random ticks and entities.
        self.update_chunk_tickets(lp);
        self.random_tick_chunks(lp, &mut scratch.ticking);
        sunrise_threads::work::clear_work();
        self.with_level(lp, |b, level, ticks| {
            // The masks the random ticks will read, built on helper threads first while the
            // parallel tick is on (`SUNRISE_PARALLEL_TICK`): the draws and ticks don't depend on them.
            if !debug && sunrise_sim::parallel::lanes() > 1 {
                sunrise_level::spans::time("random_tick_masks", || {
                    let chunks = &level.world.chunks;
                    level.random_tick_sections.prepare_masks(
                        &scratch.ticking,
                        |key| chunks.get(&key).cloned(),
                        level.facts,
                        b,
                    );
                });
            }
            sunrise_level::spans::time("random_ticks", || {
                let _rng =
                    crate::rng_count::guard_consumer(crate::rng_count::Consumer::RandomBlockTicks);
                let speed = level.game_rules().random_tick_speed;
                if debug || speed <= 0 {
                    scratch.ticking.clear();
                    return;
                }
                let (min_y_limit, max_y_limit) = (level.min_y(), level.max_y());
                for (x, z) in scratch.ticking.drain(..) {
                    let pos = sunrise_core::position::ChunkPos::new(x, z);
                    b.tick_chunk_precipitation(level, ticks, pos);
                    let mut draws = sunrise_sim::random_tick_sections::ChunkDraws::new(
                        (x, z),
                        speed,
                        min_y_limit,
                        max_y_limit,
                    );
                    loop {
                        // The chunk and its cached `RandomTickMask`s are borrowed only while
                        // the next candidate is drawn, so the tick of the hit sees the level.
                        let hit = level.world.chunks.get(&(x, z)).map(|chunk| {
                            level.random_tick_sections.next_hit(
                                &mut draws,
                                chunk,
                                level.facts,
                                |id| b.random_tick_candidate(BlockStateId(id)),
                                ticks,
                            )
                        });
                        match hit {
                            Some(Some((p, state))) => b.random_tick_state(level, ticks, p, state),
                            Some(None) => break,
                            None => {
                                while let Some(p) = draws.owed(ticks) {
                                    b.random_tick(level, ticks, p);
                                }
                                break;
                            }
                        }
                    }
                }
            });
        });
        sunrise_threads::work::clear_work();
        laps = sunrise_level::spans::laps();
        self.lan_broadcast_changes(lp);
        laps.lap("tb_broadcast");
        self.save_chunks_eagerly(lp);
        Ok(())
    }

    /// `ServerLevel.runBlockEvents` after the chunk map's tick, then the level events and moving pistons it raised.
    pub(in crate::game) fn tick_block_events(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) -> Result<()> {
        let mut laps = sunrise_level::spans::laps();
        self.with_level(lp, |b, level, ticks| {
            b.run_block_events(level, ticks);
        });
        laps.lap("tb_block_events");
        self.server_process_level_events(lp)?;
        laps.lap("tb_level_events");
        self.sync_moving_pistons(lp);
        laps.lap("tb_pistons");
        Ok(())
    }

    /// Chunks that random-tick this tick in vanilla simulation-tracker fastutil order.
    pub fn random_tick_chunks(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        out: &mut Vec<(i32, i32)>,
    ) {
        let levels = lp.lv.chunk_ticking.tickets.levels();
        out.clear();
        if let Some(keys) = levels.random_tick_keys() {
            out.extend(
                keys.iter()
                    .copied()
                    .filter(|&(x, z)| ticking_chunk(&lp.common.lv.world, x, z)),
            );
            return;
        }
        order_ticketless_chunks(
            lp.common
                .lv
                .world
                .chunks
                .ordered_keys()
                .filter(|&(x, z)| ticking_chunk(&lp.common.lv.world, x, z)),
            out,
        );
    }
    /// Track which chunks are ticking (Ticks needs chunk load/unload).
    pub fn sync_tick_chunks(&mut self, lp: &mut crate::game::server_side::ServerTurn) {
        if !lp.lv.tick_chunks.synchronize(&lp.common.lv.world.chunks) {
            return;
        }
        // Move only the added keys out so registration can borrow all of Game.
        let added = lp.lv.tick_chunks.take_added();
        for &key in &added {
            self.register_chunk_ticks(lp, key);
        }
        for &key in lp.lv.tick_chunks.removed() {
            lp.lv.chunk_ticking.random_tick_sections.remove(&key);
            lp.common.lv.portal_sections.remove(&key);
            lp.common
                .lv
                .block_ticks
                .remove_chunk(sunrise_core::position::ChunkPos::new(key.0, key.1));
            lp.common
                .lv
                .block_ticks
                .comparator_outputs
                .retain(|p, _| (p.x >> 4, p.z >> 4) != key);
            lp.lv.hoppers.retain(|p, _| (p.0 >> 4, p.2 >> 4) != key);
            // Its moving pistons were saved with it and load back with it.
            lp.common
                .lv
                .block_ticks
                .moving_pistons
                .retain(|(p, _)| (p.x >> 4, p.z >> 4) != key);
        }
        lp.lv.tick_chunks.recycle_added(added);
    }

    /// `ServerLevel.tick`: moving block entities push after entity travel.
    pub fn tick_moving_pistons(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) -> Result<()> {
        self.with_level(lp, |b, level, ticks| b.tick_block_entities(level, ticks));
        let pushes = std::mem::take(&mut lp.common.lv.block_ticks.piston_pushes);
        self.push_piston_entities(lp, pushes);
        self.server_process_level_events(lp)?;
        self.sync_moving_pistons(lp);
        Ok(())
    }

    /// `ServerLevel.tick`'s scheduled block then fluid ticks, one at a time:
    /// the side effects of each (a shrieker summoning a warden, drops, game
    /// events) happen before the next tick runs, as they do inline in vanilla.
    pub fn tick_scheduled(&mut self, lp: &mut crate::game::server_side::ServerTurn) -> Result<()> {
        for fluids in [false, true] {
            let _rng = crate::rng_count::guard_consumer(if fluids {
                crate::rng_count::Consumer::ScheduledFluids
            } else {
                crate::rng_count::Consumer::ScheduledBlocks
            });
            let mut laps = sunrise_level::spans::laps();
            let name = if fluids { "tb_fluids" } else { "tb_scheduled" };
            if !self.with_level_mode(
                lp,
                game_server::LevelAccessMode::ScheduledControl,
                |b, level, ticks| b.scheduled_begin(level, ticks, fluids),
            ) {
                laps.lap(name);
                continue;
            }
            loop {
                // Due ticks run against one level while each leaves nothing for
                // the game to apply (level events, spilled items or orbs): the
                // next one would see the same level built again.
                let more = self.with_level(lp, |b, level, ticks| {
                    loop {
                        let more = b.scheduled_step(level, ticks, fluids);
                        if !more || !level.events.is_empty() || !level.spill.is_empty() {
                            break more;
                        }
                    }
                });
                if !lp.common.lv.level_events.is_empty() {
                    self.server_process_level_events(lp)?;
                }
                if !more {
                    break;
                }
            }
            self.finish_scheduled_ticks(lp, fluids);
            laps.lap(name);
        }
        Ok(())
    }

    fn finish_scheduled_ticks(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        fluids: bool,
    ) {
        self.ensure_stateful_entity_table(lp);
        self.common
            .res
            .behaviours()
            .scheduled_finish(&mut lp.common.lv.block_ticks, fluids);
        self.server_after_with_level(lp);
    }
}

fn order_ticketless_chunks(keys: impl IntoIterator<Item = (i32, i32)>, out: &mut Vec<(i32, i32)>) {
    // ORDER: SimulationChunkTracker.chunks
    let mut order = sunrise_core::long_open_set::LongOpenHashSet::default();
    for (x, z) in keys {
        order.add(sunrise_core::position::ChunkPos::new(x, z).pack());
    }
    out.extend(order.iter().map(|packed| {
        let pos = sunrise_core::position::ChunkPos::unpack(packed);
        (pos.x, pos.z)
    }));
}

/// Visit touched positions once each in `(x, y, z)` order, skipping non-sensing blocks until a write.
fn visit_touched_entity_inside(
    b: &Behaviours,
    level: &mut GameLevel<'_>,
    ticks: &mut Ticks,
    scratch: &mut TickScratch,
) {
    visit_touched_with(b, level, ticks, scratch, |b, level, ticks, pos, state| {
        b.entity_inside_state(level, ticks, pos, state);
    });
}

fn visit_touched_with(
    b: &Behaviours,
    level: &mut GameLevel<'_>,
    ticks: &mut Ticks,
    scratch: &mut TickScratch,
    mut dispatch: impl FnMut(&Behaviours, &mut GameLevel<'_>, &mut Ticks, BlockPos, BlockStateId),
) {
    let key = |p: &BlockPos| (p.x, p.y, p.z);
    scratch.sensing.clear();
    scratch.rest.clear();
    for pos in scratch.touched.drain(..) {
        let state = level.world.block(pos.x, pos.y, pos.z);
        if b.senses_entities(state) {
            scratch.sensing.push((pos, state));
        } else {
            scratch.rest.push(pos);
        }
    }
    scratch.sensing.sort_unstable_by_key(|(p, _)| key(p));
    scratch.sensing.dedup_by_key(|(p, _)| *p);
    let looked = (
        level.world.revision,
        level.world.chunks.membership_revision(),
    );
    let mut i = 0;
    while i < scratch.sensing.len() {
        let (pos, state) = scratch.sensing[i];
        debug_assert_eq!(state, level.world.block(pos.x, pos.y, pos.z));
        dispatch(b, level, ticks, pos, state);
        i += 1;
        let now = (
            level.world.revision,
            level.world.chunks.membership_revision(),
        );
        if now != looked {
            scratch.later.clear();
            scratch.later.append(&mut scratch.rest);
            scratch
                .later
                .extend(scratch.sensing.drain(i..).map(|(p, _)| p));
            scratch.later.retain(|p| key(p) > key(&pos));
            scratch.later.sort_unstable_by_key(key);
            scratch.later.dedup();
            for pos in scratch.later.drain(..) {
                let state = level.world.block(pos.x, pos.y, pos.z);
                if b.senses_entities(state) {
                    dispatch(b, level, ticks, pos, state);
                }
            }
            break;
        }
    }
}

use sunrise_gameplay_common::game::native_hooks::SharedGameExt1 as _;
use sunrise_gameplay_common::game::piston_push::PistonPushGameExt1 as _;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "daily"]
    fn sparse_entity_inside_matches_dense_walk_including_mid_walk_writes() {
        use crate::game::native_entity_refs::tests::with_game;
        use std::sync::Arc;
        use sunrise_level::chunk::Chunk;

        let run = |sparse: bool, mutate_mid_walk: bool| {
            let mut log = Vec::new();
            let mut final_states = Vec::new();
            with_game(|game| {
                game.with_turn(|game, lp| {
                    lp.common
                        .lv
                        .world
                        .chunks
                        .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                    let reg = game.pack.assets.registry;
                    let stone = reg.default_state("minecraft:stone").unwrap();
                    let oak_plate = reg.default_state("minecraft:oak_pressure_plate").unwrap();
                    let stone_plate = reg.default_state("minecraft:stone_pressure_plate").unwrap();
                    let rail = reg.default_state("minecraft:detector_rail").unwrap();
                    let p0 = BlockPos::new(2, 64, 4);
                    let p1 = BlockPos::new(4, 64, 4);
                    let p2 = BlockPos::new(5, 64, 4);
                    let p3 = BlockPos::new(6, 64, 4);
                    for x in 2..=6 {
                        lp.common.lv.world.set(x, 63, 4, stone).unwrap();
                    }
                    lp.common.lv.world.set(p0.x, p0.y, p0.z, stone).unwrap();
                    lp.common.lv.world.set(p1.x, p1.y, p1.z, oak_plate).unwrap();
                    lp.common.lv.world.set(p2.x, p2.y, p2.z, stone).unwrap();
                    lp.common
                        .lv
                        .world
                        .set(p3.x, p3.y, p3.z, stone_plate)
                        .unwrap();
                    let touched = vec![p3, p0, p2, p1, p2, p1];
                    let mut scratch = TickScratch::default();
                    scratch.touched.extend(touched.iter().copied());
                    game.with_level(lp, |b, level, ticks| {
                        let mut handle =
                            |b: &Behaviours,
                             level: &mut GameLevel<'_>,
                             ticks: &mut Ticks,
                             pos: BlockPos,
                             state: BlockStateId| {
                                log.push((pos, state));
                                if mutate_mid_walk && pos == p1 {
                                    // Rewrite a later non-sensing block in `rest` and a later sensing block.
                                    let _ = level.world.set(p2.x, p2.y, p2.z, rail);
                                    let _ = level.world.set(p3.x, p3.y, p3.z, oak_plate);
                                }
                                b.entity_inside_state(level, ticks, pos, state);
                            };
                        if sparse {
                            visit_touched_with(b, level, ticks, &mut scratch, &mut handle);
                        } else {
                            let mut dense = touched.clone();
                            dense.sort_unstable_by_key(|p| (p.x, p.y, p.z));
                            dense.dedup();
                            for pos in dense {
                                let state = level.world.block(pos.x, pos.y, pos.z);
                                if b.senses_entities(state) {
                                    handle(b, level, ticks, pos, state);
                                }
                            }
                        }
                    });
                    for pos in [p0, p1, p2, p3] {
                        final_states.push(lp.common.lv.world.block(pos.x, pos.y, pos.z));
                    }
                });
            });
            (log, final_states)
        };

        for mutate in [false, true] {
            let dense = run(false, mutate);
            let sparse = run(true, mutate);
            assert_eq!(sparse, dense, "mutate={mutate}");
            if mutate {
                assert_eq!(sparse.0.len(), 3, "p1, newly sensing p2, mutated p3");
            } else {
                assert_eq!(sparse.0.len(), 2, "p1 and p3 only");
            }
        }
    }

    #[test]
    #[ignore = "daily"]
    fn tick_scheduled_preserves_stateful_table_and_spill_drain_on_empty_queue() {
        use crate::game::native_entity_refs::tests::{
            prepare_entity_ticking_neighborhood, with_game,
        };
        use sunrise_core::{
            position::{BlockPos, ChunkPos},
            ticks::{TickError, TickPriority},
        };
        with_game(|game| {
            game.with_turn(|game, lp| {
                // Schedule a due block tick so `tick_scheduled` exercises the production finish path.
                let pos = BlockPos::new(1, 64, 1);
                let stone_state = game
                    .common
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:stone")
                    .unwrap();
                let stone_block = game.common.res.behaviours().block(stone_state);
                prepare_entity_ticking_neighborhood(game, lp, ChunkPos::new(0, 0));
                game.level_set(lp, [pos.x, pos.y, pos.z], stone_state)
                    .unwrap();
                lp.common.lv.block_ticks.schedule_block(
                    game.common.level_data.game_time,
                    pos,
                    stone_block,
                    0,
                    TickPriority::Normal,
                );
                game.tick_scheduled(lp).unwrap();
                assert_eq!(
                    lp.common.lv.block_ticks.blocks.finish_tick(),
                    Err(TickError::NotCollecting)
                );
                assert!(
                    lp.common
                        .lv
                        .world
                        .block_entities
                        .has_stateful_entity_table()
                );

                // Exercise `finish_scheduled_ticks` directly while collecting with a live spill orb.
                lp.common
                    .lv
                    .block_ticks
                    .blocks
                    .begin_tick(game.common.level_data.game_time, 65536, |_| true)
                    .unwrap();
                game.server.spill.0.orbs.push(([1.5, 64.0, 1.5], 5, 1));
                game.finish_scheduled_ticks(lp, false);
                assert_eq!(
                    lp.common.lv.block_ticks.blocks.finish_tick(),
                    Err(TickError::NotCollecting)
                );
                assert!(game.server.spill.0.orbs.is_empty());
                assert!(
                    lp.common
                        .lv
                        .store
                        .view()
                        .iter_bases()
                        .any(|(_, base)| store_family(base.kind) == Some(Family::Orb))
                );

                // Warmed finish path with an active collecting cycle and no spills allocates zero.
                lp.common
                    .lv
                    .block_ticks
                    .blocks
                    .begin_tick(game.common.level_data.game_time, 65536, |_| true)
                    .unwrap();
                let ((), allocs) = sunrise_threads::allocation_count::measure(|| {
                    game.finish_scheduled_ticks(lp, false);
                });
                assert_eq!(
                    lp.common.lv.block_ticks.blocks.finish_tick(),
                    Err(TickError::NotCollecting)
                );
                assert_eq!(allocs, 0);
            });
        });
    }

    #[test]
    fn ticketless_random_tick_order_matches_fastutil_long_open_set() {
        let grid = (-3..=3).flat_map(|x| (-3..=3).map(move |z| (x, z)));
        let mut out = Vec::new();
        order_ticketless_chunks(grid, &mut out);
        assert_eq!(out.len(), 49);
        assert_eq!(out[0], (0, 0));
        let packed: Vec<i64> = out
            .iter()
            .map(|&(x, z)| sunrise_core::position::ChunkPos::new(x, z).pack())
            .collect();
        // Fastutil 8.5.18 LongOpenHashSet order for (-3..=3)x(-3..=3) across rehash.
        assert_eq!(
            &packed[..8],
            &[
                0i64,
                -12884901887,
                12884901887,
                8589934589,
                8589934591,
                -8589934589,
                -8589934591,
                -8589934593,
            ]
        );
    }
}
