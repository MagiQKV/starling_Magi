use super::*;

impl crate::game::ServerGame<'_> {
    pub(in crate::game) fn server_clear_lod(&mut self) {}
    pub fn server_update_world(&mut self, lp: &mut crate::game::server_side::ServerTurn) {
        if let Err(error) = self.server_update_world_with_eviction(lp, false) {
            log::error!("Sunrise: failed to save unloaded chunks or entities: {error}");
        }
    }

    /// Forced idle eviction waits for writes before retiring columns.
    pub(in crate::game) fn server_update_world_with_eviction(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        wait: bool,
    ) -> Result<()> {
        let dim = lp.common.lv.dim();
        self.ask_edited_light_emission(lp, dim);
        sunrise_level::spans::time("tick_pregen", || self.tick_pregen(lp));
        if self.defer_chunk_disk_save() {
            return if wait {
                self.admit_level_save(lp)
            } else {
                Ok(())
            };
        }
        self.prune_disabled_async_chunk_requests(lp);
        let areas = lp.lv.streaming.extra.len();
        self.update_world_server(lp, dim);
        lp.lv.streaming.hold_unknown_tickets();
        let mut plan = sunrise_level::spans::time("streaming_plan", || {
            let mut step = lp.lv.streaming.begin_plan_update(&mut lp.common.lv.world);
            loop {
                match step {
                    sunrise_level::chunk_streamer::ChunkPlanStep::Ready(plan) => break plan,
                    sunrise_level::chunk_streamer::ChunkPlanStep::Save { chunk, resume } => {
                        self.save_late_full_chunk(lp, chunk);
                        step = lp
                            .lv
                            .streaming
                            .resume_plan_update(&mut lp.common.lv.world, resume);
                    }
                }
            }
        });
        if wait {
            // Do not replace stored entities while their load is pending.
            plan.retain_unloading_columns(|key| !lp.common.lv.world.entities_pending.contains(key));
        }
        let saved = (|| -> Result<_> {
            let keys = plan.unloading_columns();
            if keys.is_empty() {
                return Ok((Vec::new(), HashSet::new(), None));
            }
            self.admit_level_save(lp)?;
            let chunks = self.with_entities(
                lp,
                keys.iter()
                    .filter(|key| lp.common.lv.world.modified.contains(key))
                    .filter_map(|key| lp.common.lv.world.chunks.get(key)),
            );
            // `SaveDir::entity_records` is the single filter for failed entity
            // reads: capture the unloading snapshots, then remove and notify
            // only for the chunks that were actually queued/saved.
            let (mut entities, mut refused_entities) = self.unloading_entity_snapshots(lp, keys);
            let mut counts = Vec::new();
            if mod_api::__private::listened(mod_api::HookId::EntitiesUnload) {
                counts.extend(entities.iter().map(|(key, rows)| (*key, rows.len())));
            }
            let publications = self.entity_chunk_publications(lp, &mut entities)?;
            let refusal = publications.refusal();
            refused_entities.extend(publications.refused.iter().map(|(key, _)| *key));
            let owned = publications.ready;
            let saved_entities = if wait {
                let mut saved_entities: HashSet<_> = entities.iter().map(|(key, _)| *key).collect();
                let refused = lp.lv.save.0.save_eviction(
                    &chunks,
                    self.common.pack.assets.registry,
                    world_biomes!(self),
                    entities,
                    owned,
                )?;
                saved_entities.retain(|key| !refused.contains(key));
                plan.retain_unloading_columns(|key| {
                    !refused.contains(key) && !refused_entities.contains(key)
                });
                saved_entities
            } else {
                if !chunks.is_empty() {
                    lp.lv.save.0.save_later(
                        &chunks,
                        self.common.pack.assets.registry,
                        world_biomes!(self),
                    )?;
                }
                let saved_entities = lp.lv.save.0.save_entities_later_owned(entities, owned)?;
                plan.retain_unloading_columns(|key| !refused_entities.contains(key));
                saved_entities
            };
            Ok((counts, saved_entities, refusal))
        })();
        if saved.is_err() {
            plan.keep_columns();
            lp.lv.streaming.force_unload_sweep();
        }
        let (commit, protos) = lp
            .lv
            .streaming
            .prepare_commit(&mut lp.common.lv.world, &mut plan);
        let unloaded_columns = plan.unloading_columns();
        lp.lv.streaming.submit_protos(protos);
        let unloaded = sunrise_level::spans::time("streaming", || {
            lp.lv
                .streaming
                .complete_commit(&mut lp.common.lv.world, commit)
        });
        lp.lv.streaming.extra.truncate(areas);
        sunrise_level::spans::time("spawn_fresh_chunks", || self.spawn_fresh_chunks(lp));
        self.ask_loaded_light_emission(lp, 0);
        sunrise_level::spans::time("mods_chunks_changed", || {
            self.native_chunks_loaded(lp);
            self.native_chunks_unloaded(lp, &unloaded);
        });
        self.process_async_chunk_requests(lp);
        for key in unloaded_columns {
            lp.common.lv.world.modified.remove(key);
            lp.common.lv.world.modified.unloaded(key);
        }
        if !unloaded_columns.is_empty() {
            if let Ok((counts, saved_entities, _)) = &saved {
                let removed_entities: HashSet<_> = saved_entities
                    .intersection(unloaded_columns)
                    .copied()
                    .collect();
                self.remove_unloading_entities(lp, &removed_entities);
                for &(chunk, count) in counts {
                    if removed_entities.contains(&chunk) {
                        self.native_entities_unload(lp, dim.id(), [chunk.0, chunk.1], count);
                    }
                }
            }
            sunrise_level::spans::time("unload_block_entities", || {
                for &column in unloaded_columns {
                    lp.common.lv.world.block_entities.unload_column(column);
                }
            });
            lp.common
                .lv
                .world
                .block_names
                .retain(|p, _| !unloaded_columns.contains(&(p.0 >> 4, p.2 >> 4)));
        }
        sunrise_level::spans::time("sync_tick_chunks", || self.sync_tick_chunks(lp));
        match saved? {
            (_, _, Some(refusal)) => Err(refusal.into()),
            _ => Ok(()),
        }
    }

    /// K11.O candidates for this level's entity chunk snapshots after ownership suppression, with refused chunks removed from `chunks`; none for an unbound folder, and an error when ownership cannot be read, so no unfiltered snapshot publishes.
    pub(in crate::game) fn entity_chunk_publications(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        chunks: &mut Vec<((i32, i32), Vec<sunrise_core::nbt::Tag>)>,
    ) -> std::io::Result<crate::game::server_side::entity_io::ChunkPublications> {
        let unbound = crate::game::server_side::entity_io::ChunkPublications {
            ready: Vec::new(),
            refused: Vec::new(),
        };
        if !lp.lv.save.0.is_ownership_bound() {
            return Ok(unbound);
        }
        let Some(ownership) = self
            .server
            .session
            .0
            .root()
            .ok()
            .and_then(|root| root.ownership())
        else {
            return Ok(unbound);
        };
        crate::game::server_side::entity_io::prepare_chunk_publications(
            lp.common.lv.dim().id(),
            &lp.lv.save.0,
            ownership,
            &crate::game::server_side::entity_io::player_ridden_roots(lp),
            chunks,
        )
    }
    #[inline(always)]
    pub(in crate::game::server_side) fn update_world_server(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        dim: Dim,
    ) {
        // The configuration connection is not a guest and owns no player area.
        // `extra` finishes chunks through radius + 1, even with no players.
        lp.lv.streaming.extra.extend(
            lp.lv
                .chunk_ticking
                .tickets
                .spawn_areas()
                .map(|(center, radius)| (center, radius - 1)),
        );
        if let Some(host) = &self.server.lan {
            lp.lv.streaming.extra.extend(
                host.hub
                    .lan
                    .configuration_tasks
                    .loading_spawns(dim.id())
                    .filter(|&center| !lp.lv.chunk_ticking.tickets.holds_player_spawn(center))
                    .map(|center| (center, sunrise_sim::ticket_levels::PLAYER_SPAWN_RADIUS - 1)),
            );
        }
        lp.lv.streaming.extra.extend(
            self.server
                .server_trips
                .iter()
                .flat_map(|trip| trip.spawn_destination_areas(dim)),
        );
        let waiting = std::mem::take(&mut self.server.spawn_wait);
        lp.lv
            .streaming
            .extra
            .extend(waiting.into_iter().map(|chunk| (chunk, 0)));
    }
}

use sunrise_gameplay_common::game::native_hooks::SharedGameExt1 as _;
