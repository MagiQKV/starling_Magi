//! Bulk block edits, chunk relighting and chunk resends for server mods.
use crate::game::ServerGame;
use crate::game::server_side::levels::Levels;
use sunrise_level::chunk_streamer::ChunkStreamer;
use sunrise_level::world::World;
use sunrise_sim::lan::hub::Hub;

impl ServerGame<'_> {
    /// For a server mod: the runs made at once, straight into the chunks of this server level
    /// (active or parked), with what `fill ... strict` does for block entities (a block replaced
    /// by another loses its block entity, and a new block gets the one `set_block` would give it,
    /// a mod block's included); no neighbour is told, and changed chunks go to players whole.
    /// Runs in unloaded chunks and parts of runs outside the column are skipped.
    pub(in crate::game) fn level_edit_blocks(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        level: mod_api::LevelRef,
        edit: &mod_api::BlockEdit,
    ) -> Result<u64, mod_api::BlockEditError> {
        let started = std::time::Instant::now();
        let changed = self.in_handle_level(
            lp,
            level,
            mod_api::BlockEditError::Unavailable,
            mod_api::BlockEditError::Stale,
            |game, lp| game.apply_block_edit(lp, edit),
        )?;
        let ms = started.elapsed().as_secs_f32() * 1000.0;
        if self
            .common
            .options
            .spikes
            .is_some_and(|threshold| ms > threshold)
        {
            log::info!(
                "Sunrise: slow mod block edit {ms:.1} ms ({} runs, {changed} blocks)", // java-string: spike diagnostic log, not vanilla text
                edit.runs.len()
            );
        }
        Ok(changed)
    }
    /// Resolve an open server level, its streaming scheduler, and its server's hub, without
    /// switching levels.
    fn resolve_chunk_level_mut<'a>(
        &'a mut self,
        lp: &'a mut crate::game::server_side::ServerTurn,
        level: mod_api::LevelRef,
    ) -> Result<(&'a mut World, &'a mut ChunkStreamer, Option<&'a Hub>), mod_api::ChunkRefusal>
    {
        use mod_api::ChunkRefusal;
        if !self.common.is_logical_server() {
            return Err(ChunkRefusal::Client);
        }
        if !self.level_handle_current(lp, level) {
            return Err(ChunkRefusal::Stale);
        }
        let (world, streaming) = select_chunk_level(
            level,
            level.dimension() == lp.common.lv.dim().key(),
            (&mut lp.common.lv.world, &mut lp.lv.streaming),
            &mut self.server.levels.0,
        )?;
        Ok((
            world,
            streaming,
            self.server.lan.as_ref().map(|host| &host.hub),
        ))
    }
    /// `chunks` of any open server level (active or parked), and the loaded ring around each
    /// loaded chunk, queued to be lit again whole on that level's light engine
    /// (`World::dirty_light`, matching vanilla `ThreadedLevelLightEngine` queueing and batching):
    /// light jobs run asynchronously on the owning level's light updates, never synchronously on
    /// this call. Returns how many columns were newly queued (ring included, columns already
    /// waiting not counted).
    pub(in crate::game) fn level_relight_chunks(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        level: mod_api::LevelRef,
        chunks: &[[i32; 2]],
    ) -> Result<u32, mod_api::ChunkRefusal> {
        let (world, _, _) = self.resolve_chunk_level_mut(lp, level)?;
        let mut queued = 0u32;
        for &[x, z] in chunks {
            if !world.chunks.contains_key(&(x, z)) {
                continue;
            }
            for dz in -1..=1 {
                let Some(nz) = z.checked_add(dz) else {
                    continue;
                };
                for dx in -1..=1 {
                    let Some(nx) = x.checked_add(dx) else {
                        continue;
                    };
                    let key = (nx, nz);
                    if world.chunks.contains_key(&key) && world.dirty_light.insert(key) {
                        queued = queued.saturating_add(1);
                    }
                }
            }
        }
        Ok(queued)
    }
    /// Queue a loaded chunk to go whole to the players who hold it, on its level's block-change
    /// broadcast after the column's pending light work (`ChunkMap.waitForLightBeforeSending`).
    pub(in crate::game) fn chunk_resend(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        chunk: mod_api::ChunkRef,
    ) -> Result<(), mod_api::ChunkRefusal> {
        let level = chunk.level();
        let [x, z] = chunk.pos();
        let (world, streaming, hub) = self.resolve_chunk_level_mut(lp, level)?;
        if !world.chunks.contains_key(&(x, z)) {
            return Err(mod_api::ChunkRefusal::NotLoaded);
        }
        if hub.is_some_and(|hub| hub.has_chunk_resend_target(level.dimension_id(), (x, z))) {
            streaming.queue_chunk_resend(world, (x, z));
        }
        Ok(())
    }
}

#[inline(always)]
fn select_chunk_level<'a>(
    level: mod_api::LevelRef,
    is_active: bool,
    active: (&'a mut World, &'a mut ChunkStreamer),
    levels: &'a mut Levels,
) -> Result<(&'a mut World, &'a mut ChunkStreamer), mod_api::ChunkRefusal> {
    if is_active {
        return Ok(active);
    }
    let parked = levels
        .home_mut_of(level.dimension_id())
        .ok_or(mod_api::ChunkRefusal::Stale)?;
    Ok((&mut parked.common.world, &mut parked.server.streaming))
}

#[cfg(test)]
mod tests {
    use crate::game::native_entity_refs::tests::with_game;
    use crate::game::native_guest_turn_tests::{add_fixture_guests, open_fixture_hub};
    use mod_api::{ChunkRefusal, LevelRef, WorldEpoch};
    use std::sync::Arc;
    use sunrise_gameplay_common::game::{
        Dim, execution_role::ExecutionRole,
        native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _,
    };
    use sunrise_level::chunk::Chunk;

    #[test]
    #[ignore = "daily"]
    fn chunk_resolver_selects_the_world_and_streamer_for_each_open_owner() {
        with_game(|game| {
            game.with_turn(|game, lp| {
                let overworld = game.level(lp, Dim::Overworld.id()).unwrap();
                let nether_id = game.test_admit(
                    lp,
                    crate::game::server_side::admission::LevelChoice::fixture(Dim::Nether),
                );
                game.run_in_level(lp, nether_id, |game, lp| {
                    let nether = game.level(lp, Dim::Nether.id()).unwrap();
                    let registry = game.common.pack.assets.registry;
                    let air = registry.default_state("minecraft:air").unwrap();
                    let stone = registry.default_state("minecraft:stone").unwrap();
                    let netherrack = registry.default_state("minecraft:netherrack").unwrap();
                    let (cx, cz) = (100, 100);
                    let (x, y, z) = (1608, 64, 1608);

                    let parked = game
                        .server
                        .levels
                        .0
                        .home_mut_of(Dim::Overworld.id())
                        .unwrap();
                    for (world, streamer, radius) in [
                        (&mut lp.common.lv.world, &mut lp.lv.streaming, 11),
                        (&mut parked.common.world, &mut parked.server.streaming, 7),
                    ] {
                        world.chunks.insert(
                            (cx, cz),
                            Arc::new(Chunk::with_layout(cx, cz, world.shape.column())),
                        );
                        streamer.radius = radius;
                    }

                    let (world, streamer, hub) =
                        game.resolve_chunk_level_mut(lp, overworld).unwrap();
                    assert_eq!(streamer.radius, 7);
                    assert!(hub.is_none());
                    world.set(x, y, z, stone).unwrap();
                    assert_eq!(lp.common.lv.dim(), Dim::Nether);
                    assert_eq!(lp.common.lv.world.block(x, y, z), air);

                    let (world, streamer, hub) = game.resolve_chunk_level_mut(lp, nether).unwrap();
                    assert_eq!(streamer.radius, 11);
                    assert!(hub.is_none());
                    world.set(x, y, z, netherrack).unwrap();
                    assert_eq!(lp.common.lv.world.block(x, y, z), netherrack);
                    let parked = game.server.levels.0.home_of(Dim::Overworld.id()).unwrap();
                    assert_eq!(parked.common.world.block(x, y, z), stone);

                    let stale = LevelRef::new(
                        WorldEpoch::new(overworld.epoch().get() + 1),
                        overworld.dimension(),
                    );
                    let missing = LevelRef::new(nether.epoch(), Dim::End.key());
                    assert!(game.level_handle_current(lp, missing));
                    assert!(matches!(
                        game.resolve_chunk_level_mut(lp, stale),
                        Err(ChunkRefusal::Stale)
                    ));
                    assert!(matches!(
                        game.resolve_chunk_level_mut(lp, missing),
                        Err(ChunkRefusal::Stale)
                    ));

                    open_fixture_hub(game, lp);
                    add_fixture_guests(game);
                    game.server
                        .lan
                        .as_mut()
                        .unwrap()
                        .hub
                        .guests
                        .update(0, |guest| {
                            guest.dimension = Dim::Overworld.id().into();
                            guest.center = Some((cx, cz));
                            guest.set_address(sunrise_sim::lan::conn::MEMORY_ADDRESS);
                            guest.sent_chunks.insert((cx, cz));
                        });
                    let chunk = mod_api::__private::game::chunk_ref(overworld, [cx, cz]);
                    assert_eq!(
                        chunk.resend(&mut crate::game::server_side::ServerAt { g: game, lp }),
                        Ok(())
                    );
                    let parked = game.server.levels.0.home_of(Dim::Overworld.id()).unwrap();
                    assert!(parked.common.world.chunk_resends.contains_key(&(cx, cz)));
                    assert!(lp.common.lv.world.chunk_resends.is_empty());

                    let role = std::mem::replace(
                        &mut game.common.options.execution_role,
                        ExecutionRole::Client,
                    );
                    let refused = matches!(
                        game.resolve_chunk_level_mut(lp, nether),
                        Err(ChunkRefusal::Client)
                    );
                    game.common.options.execution_role = role;
                    assert!(refused);
                })
                .unwrap();
            })
        });
    }
}
