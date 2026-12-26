//! The block phases of a level's tick (`ServerLevel.tick`): scheduled ticks, random ticks in the
//! chunks the tickets simulate, block events and moving pistons (`tick_blocks`).
use super::*;

impl crate::game::ServerGame<'_> {
    /// ServerLevel.tick block phases: scheduled ticks, random ticks in the
    /// chunks the tickets simulate, block events and moving pistons.
    /// The length the block log had after the changed blocks went out
    /// (`ServerChunkCache.tick`'s broadcast), before the block events and the
    /// block entities ran.
    pub fn tick_blocks(&mut self) -> Result<Option<usize>> {
        let mut scratch = std::mem::take(&mut self.server.tick_scratch);
        let result = self.tick_blocks_with_scratch(&mut scratch);
        self.server.tick_scratch = scratch;
        result
    }
    pub(in crate::game::server_side) fn tick_blocks_with_scratch(
        &mut self,
        scratch: &mut TickScratch,
    ) -> Result<Option<usize>> {
        let mut laps = sunrise_level::spans::laps();
        // ServerChunkCache.tick: the tickets that time out.
        let world = &self.common.world;
        self.server
            .chunk_ticking
            .tickets
            .tick_portal(|ticket| portal_ticket_can_expire(world, ticket));
        self.sync_tick_chunks();
        self.start_ticking_chunks();
        laps.lap("tb_tickets");
        // Entity.checkInsideBlocks for the plates, tripwires, detector rails and
        // buttons under the players (the host and the LAN guests), the minecarts
        // and the arrows (the mobs and other entities are added in `with_level`
        // below).
        scratch.inside.clear();
        let guests = self.lan_block_trigger_boxes();
        let boxes = self
            .common
            .player
            .iter()
            .filter(|_| !self.common.spectator())
            .map(|p| {
                let w = f64::from(p.dimensions.width) / 2.0;
                let h = f64::from(p.dimensions.height);
                (
                    [p.position.x - w, p.position.y, p.position.z - w],
                    [p.position.x + w, p.position.y + h, p.position.z + w],
                )
            })
            .chain(self.common.entities.carts.iter().map(|c| {
                let p = c.core.position;
                (
                    [p.x - 0.49, p.y, p.z - 0.49],
                    [p.x + 0.49, p.y + 0.7, p.z + 0.49],
                )
            }))
            .chain(guests);
        for (lo, hi) in boxes {
            for x in (lo[0] + 1e-7).floor() as i32..=(hi[0] - 1e-7).floor() as i32 {
                for y in (lo[1] + 1e-7).floor() as i32..=(hi[1] - 1e-7).floor() as i32 {
                    for z in (lo[2] + 1e-7).floor() as i32..=(hi[2] - 1e-7).floor() as i32 {
                        scratch.inside.push(BlockPos::new(x, y, z));
                    }
                }
            }
        }
        // AbstractArrow.applyEffectsFromBlocks: the blocks every arrow passed
        // through this tick (a wooden button is pressed by one inside it), and
        // the ones a thrown trident is in.
        for p in self
            .common
            .entities
            .projectiles
            .iter()
            .filter(|p| p.arrow.is_some())
        {
            scratch
                .inside
                .extend(sunrise_sim::entities::arrows::blocks_inside(
                    p.previous,
                    p.core.position,
                ));
        }
        for t in &self.common.entities.tridents {
            scratch
                .inside
                .extend(sunrise_sim::entities::arrows::blocks_inside(
                    t.core.position,
                    t.core.position,
                ));
        }
        // BigDripleafBlock.entityInside also asks whether the player stands on
        // the ground and how high its feet are: the leaves its box's feet
        // layer is inside (the host and the LAN guests).
        scratch.standing.clear();
        let feet = self
            .common
            .player
            .iter()
            .filter(|_| !self.common.spectator())
            .map(|p| {
                (
                    [p.position.x, p.position.y, p.position.z],
                    p.ground.on_ground,
                    f64::from(p.dimensions.width) / 2.0,
                )
            })
            .chain(
                self.lan_guest_feet()
                    .into_iter()
                    .map(|(at, on_ground)| (at, on_ground, 0.3)),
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
        let entity_ticking = self.entity_ticking_area();
        let first_contact_drop = self.server.next_entity + 1;
        self.with_level(|b, level, ticks| {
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
            use entity::{Entity as _, for_each_entity};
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
            for_each_entity!(level.entities(), entity => {
                if entity.triggers_blocks() && entity.sweeps_blocks_inside() {
                    let at = entity.position();
                    if entity_ticking(at.x.floor() as i32, at.z.floor() as i32) {
                        touch(entity.bounds());
                    }
                }
            });
            for crystal in level.crystals {
                touch(crystal.bounds());
            }
            for &(bounds, applies) in &level.trigger_hooks {
                if applies {
                    touch(bounds);
                }
            }
            for &bounds in &level.trigger_extras {
                touch(bounds);
            }
            for pos in scratch.inside.drain(..) {
                b.entity_inside(level, ticks, pos);
            }
            // The touched blocks go once each, in (x, y, z) order. Only an
            // entity-sensing block does anything there, so the others are
            // passed over while no block has changed since they were looked
            // at (they are still not sensing), and only the few sensing ones
            // are sorted. Once a block changes, every later one goes, as the
            // whole sorted list would.
            let key = |p: &BlockPos| (p.x, p.y, p.z);
            scratch.sensing.clear();
            scratch.rest.clear();
            for pos in scratch.touched.drain(..) {
                if b.senses_entities(level.world.block(pos.x, pos.y, pos.z)) {
                    scratch.sensing.push(pos);
                } else {
                    scratch.rest.push(pos);
                }
            }
            scratch.sensing.sort_unstable_by_key(key);
            scratch.sensing.dedup();
            let looked = (
                level.world.revision,
                level.world.chunks.membership_revision(),
            );
            let mut i = 0;
            while i < scratch.sensing.len() {
                let pos = scratch.sensing[i];
                b.entity_inside(level, ticks, pos);
                i += 1;
                let now = (
                    level.world.revision,
                    level.world.chunks.membership_revision(),
                );
                if now != looked {
                    scratch.later.clear();
                    scratch.later.append(&mut scratch.rest);
                    scratch.later.extend(scratch.sensing.drain(i..));
                    scratch.later.retain(|p| key(p) > key(&pos));
                    scratch.later.sort_unstable_by_key(key);
                    scratch.later.dedup();
                    for pos in scratch.later.drain(..) {
                        b.entity_inside(level, ticks, pos);
                    }
                    break;
                }
            }
            for (pos, on_ground, feet_y) in scratch.standing.drain(..) {
                b.entity_on_big_dripleaf(level, ticks, pos, on_ground, feet_y);
            }
        });
        self.server_process_level_events()?;
        self.server.contact_drops = first_contact_drop..self.server.next_entity + 1;
        laps.lap("tb_entity_inside");
        // ServerLevel.tick: a Debug world runs no scheduled block or fluid ticks, and
        // ServerChunkCache.tickChunks no random ticks.
        let debug = self.server.world_debug;
        if !debug {
            self.tick_scheduled()?;
        }
        // ServerLevel.tick runs DistanceManager.runAllUpdates after scheduled ticks and before random ticks and entities.
        self.update_chunk_tickets();
        self.random_tick_chunks(&mut scratch.ticking);
        sunrise_threads::work::clear_work();
        self.with_level(|b, level, ticks| {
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
        let sent = self.lan_broadcast_changes();
        laps.lap("tb_broadcast");
        self.save_chunks_eagerly();
        self.with_level(|b, level, ticks| {
            b.run_block_events(level, ticks);
        });
        laps.lap("tb_block_events");
        self.server_process_level_events()?;
        laps.lap("tb_level_events");
        self.sync_moving_pistons();
        laps.lap("tb_pistons");
        Ok(sent)
    }

    /// The ticks shown by this frame; still mode follows world time.
    /// `ChunkMap.forEachBlockTickingChunk`: the chunks that random tick this
    /// tick, empty ones included (`tickChunk` still draws for precipitation in
    /// those).
    ///
    /// Vanilla walks the simulation tracker's own table, whose order doesn't
    /// follow chunk loading. The world map's order does: it is filled as the
    /// streaming workers finish, so the level random's draws landed on other
    /// blocks from one run of a world to the next (#15164). Chunk position
    /// order is the same every run; vanilla's exact order is its fastutil
    /// table's slot order, which follows that table's whole history.
    pub fn random_tick_chunks(&self, out: &mut Vec<(i32, i32)>) {
        let levels = self.server.chunk_ticking.tickets.levels();
        out.clear();
        if let Some(keys) = levels.random_tick_keys() {
            out.extend(
                keys.iter()
                    .copied()
                    .filter(|&(x, z)| ticking_chunk(&self.common.world, x, z)),
            );
            return;
        }
        out.extend(
            self.common
                .world
                .chunks
                .keys()
                .copied()
                .filter(|&(x, z)| ticking_chunk(&self.common.world, x, z)),
        );
        out.sort_unstable();
    }
    /// Track which chunks are ticking (Ticks needs chunk load/unload).
    pub fn sync_tick_chunks(&mut self) {
        if !self
            .server
            .tick_chunks
            .synchronize(&self.common.world.chunks)
        {
            return;
        }
        // Move only the added keys out so registration can borrow all of Game.
        let added = self.server.tick_chunks.take_added();
        for &key in &added {
            self.register_chunk_ticks(key);
        }
        for &key in self.server.tick_chunks.removed() {
            self.server.chunk_ticking.random_tick_sections.remove(&key);
            self.common.portal_sections.remove(&key);
            self.common
                .block_ticks
                .remove_chunk(sunrise_core::position::ChunkPos::new(key.0, key.1));
            self.common
                .block_ticks
                .comparator_outputs
                .retain(|p, _| (p.x >> 4, p.z >> 4) != key);
            self.server
                .hoppers
                .retain(|p, _| (p.0 >> 4, p.2 >> 4) != key);
            // Its moving pistons were saved with it and load back with it.
            self.common
                .block_ticks
                .moving_pistons
                .retain(|(p, _)| (p.x >> 4, p.z >> 4) != key);
        }
        self.server.tick_chunks.recycle_added(added);
    }

    /// `ServerLevel.tick`: moving block entities push after entity travel.
    pub fn tick_moving_pistons(&mut self) -> Result<()> {
        self.with_level(|b, level, ticks| b.tick_block_entities(level, ticks));
        let pushes = std::mem::take(&mut self.common.block_ticks.piston_pushes);
        self.push_piston_entities(pushes);
        self.server_process_level_events()?;
        self.sync_moving_pistons();
        Ok(())
    }

    /// `ServerLevel.tick`'s scheduled block then fluid ticks, one at a time:
    /// the side effects of each (a shrieker summoning a warden, drops, game
    /// events) happen before the next tick runs, as they do inline in vanilla.
    pub fn tick_scheduled(&mut self) -> Result<()> {
        for fluids in [false, true] {
            let _rng = crate::rng_count::guard_consumer(if fluids {
                crate::rng_count::Consumer::ScheduledFluids
            } else {
                crate::rng_count::Consumer::ScheduledBlocks
            });
            let mut laps = sunrise_level::spans::laps();
            let name = if fluids { "tb_fluids" } else { "tb_scheduled" };
            if !self.with_level(|b, level, ticks| b.scheduled_begin(level, ticks, fluids)) {
                laps.lap(name);
                continue;
            }
            loop {
                // Due ticks run against one level while each leaves nothing for
                // the game to apply (level events, spilled items or orbs): the
                // next one would see the same level built again.
                let more = self.with_level(|b, level, ticks| {
                    loop {
                        let more = b.scheduled_step(level, ticks, fluids);
                        if !more || !level.events.is_empty() || !level.spill.is_empty() {
                            break more;
                        }
                    }
                });
                if !self.common.level_events.is_empty() {
                    self.server_process_level_events()?;
                }
                if !more {
                    break;
                }
            }
            self.with_level(|b, _, ticks| b.scheduled_finish(ticks, fluids));
            laps.lap(name);
        }
        Ok(())
    }
}

use sunrise_gameplay_common::game::piston_push::PistonPushGameExt1 as _;
