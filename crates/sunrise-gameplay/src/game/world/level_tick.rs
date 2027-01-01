//! The level tick (`tick_world`) that walks `LEVEL_SCHEDULE`, and the entity walk with its level-wide residual (`tick_mobs`).
use super::tick_schedule::{LEVEL_SCHEDULE, Phase, Step};
use super::*;
use sunrise_gameplay_common::game::creatures::ModGameExt1 as _;
use sunrise_sim::tick_schedule::MobResidual;

impl crate::game::ServerGame<'_> {
    /// One level's tick after `tick_lan_ingress` drained every player's packets: effects, entities, blocks and the tracker's send pass.
    pub fn tick_world(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        running: bool,
    ) -> Result<()> {
        self.refresh_codec_cache(lp);
        let console_acting = self
            .server
            .players
            .actor()
            .is_none_or(|key| key == crate::game::server_side::players::PlayerKey::CONSOLE);
        if console_acting {
            self.sync_acting_player_store_body(lp);
        }
        for phase in LEVEL_SCHEDULE {
            let steps = match phase {
                Phase::Always(steps) => steps,
                Phase::Running(steps) if running => steps,
                Phase::Frozen(steps) if !running => steps,
                _ => continue,
            };
            for &step in *steps {
                match step {
                    Step::PrepareLevel => {
                        span("mods_joins_flush", || self.native_joins_flush(lp, false, 0));
                        span("share_spawn_conditions", || self.share_spawn_conditions(lp));
                        sunrise_sim::mobs::sulfur_cube::set_tnt_explodes(
                            self.common
                                .ui
                                .rules
                                .bool_at(sunrise_game_data::gamerules::vanilla::TNT_EXPLODES),
                        );
                        self.update_chunk_tickets(lp);
                        self.score_destroyed_entities(lp);
                    }
                    Step::Effects => {
                        sunrise_level::spans::time("tick_effects", || {
                            self.tick_effects(lp, running)
                        });
                    }
                    Step::PlayerUsing => {
                        lp.pl.shield_cooldown = lp.pl.shield_cooldown.saturating_sub(1);
                        lp.common.pl.cooldowns.tick();
                        sunrise_level::spans::time("tick_using", || {
                            crate::rng_count::in_consumer(
                                crate::rng_count::Consumer::PlayerUsing,
                                || self.tick_using_server(lp),
                            )
                        });
                    }
                    Step::PostprocessChunks => {
                        sunrise_level::spans::time("postprocess_chunks", || {
                            self.postprocess_chunks(lp)
                        })?;
                    }
                    Step::Blocks => {
                        sunrise_level::spans::time("tick_blocks", || self.tick_blocks(lp))?;
                        span("mods_joins_flush", || self.native_joins_flush(lp, false, 0));
                    }
                    Step::DragonFight => {
                        if self.owns_fight(lp.common.lv.dim())
                            && self.fight_ticks(lp, lp.common.lv.dim())
                        {
                            span("tick_dragon_fight", || self.tick_fight(lp));
                            span("mods_joins_flush", || self.native_joins_flush(lp, false, 0));
                        }
                    }
                    Step::SaveFrozenChunks => {
                        span("save_chunks_eagerly", || self.save_chunks_eagerly(lp));
                    }
                    Step::ChunkMapTick => {
                        span("tick_chunk_map", || self.tick_chunk_map(lp));
                    }
                    Step::BlockEvents => {
                        sunrise_level::spans::time("tick_block_events", || {
                            self.tick_block_events(lp)
                        })?;
                    }
                    Step::Spawners => {
                        let ids_open = !self.entity_ids_exhausted();
                        if ids_open {
                            sunrise_level::spans::time("spawn_raids", || {
                                crate::rng_count::in_consumer(
                                    crate::rng_count::Consumer::Raids,
                                    || self.tick_raids(lp),
                                )
                            });
                        }
                        sunrise_level::spans::time("tick_thunder", || {
                            crate::rng_count::in_consumer(
                                crate::rng_count::Consumer::Thunder,
                                || self.tick_thunder(lp),
                            )
                        });
                        if ids_open && !self.server.world_debug {
                            sunrise_level::spans::time("spawn_natural", || {
                                crate::rng_count::in_consumer(
                                    crate::rng_count::Consumer::NaturalSpawning,
                                    || self.spawn_natural(lp),
                                )
                            });
                            if self
                                .common
                                .ui
                                .rules
                                .bool_at(sunrise_game_data::gamerules::vanilla::SPAWN_MOBS)
                            {
                                sunrise_level::spans::time("spawn_custom", || {
                                    crate::rng_count::in_consumer(
                                        crate::rng_count::Consumer::CustomSpawners,
                                        || self.tick_custom_spawners(lp),
                                    )
                                });
                            }
                        }
                    }
                    Step::Lecterns => {
                        sunrise_level::spans::time("tick_lecterns", || self.tick_lecterns(lp));
                    }
                    Step::MapsAndCompasses => {
                        sunrise_level::spans::time("tick_maps", || self.tick_maps(lp));
                        self.tick_lodestone_compasses(lp);
                    }
                    Step::Entities => {
                        self.begin_level_entity_walk(lp);
                        sunrise_level::spans::time("tick_entities", || {
                            self.tick_entities(lp, running)
                        })?;
                    }
                    Step::ContainerViewers => {
                        sunrise_level::spans::time("recheck_golem_openers", || {
                            self.recheck_golem_openers(lp)
                        });
                        span("mod_viewers", || self.tick_mod_container_viewers(lp));
                    }
                    Step::FlushEntityChanges => {
                        span("mods_joins_flush", || self.native_joins_flush(lp, false, 0));
                        span("mods_leaves_flush", || self.native_leaves_flush(lp));
                    }
                    Step::ResolveEntityPortals => {
                        sunrise_level::spans::time("entity_portals", || {
                            self.find_entity_portals(lp);
                            self.resolve_arrivals(lp);
                        });
                        self.drain_transfers_at_level_tick(lp);
                    }
                    Step::HubLevelPass => {
                        if self.server.players.actor().is_none_or(|key| {
                            key == crate::game::server_side::players::PlayerKey::CONSOLE
                        }) {
                            self.sync_acting_player_store_body(lp);
                        }
                        sunrise_level::spans::time("tick_lan", || self.tick_level_hub(lp));
                    }
                    Step::Sleep => {
                        sunrise_level::spans::time("tick_sleep", || self.tick_sleep(lp));
                        span("sleep_status", || self.announce_sleep_status(lp));
                        span("sleep_status", || self.free_left_beds(lp));
                    }
                    Step::End => {
                        sunrise_level::spans::time("tick_end", || self.tick_end(lp))?;
                        sunrise_level::spans::time("end_gateways", || {
                            self.find_end_gateway_portals(lp);
                            self.resolve_end_gateway_arrivals(lp)
                        })?;
                        span("end_gateways", || self.keep_gateway_destinations(lp));
                    }
                    Step::MovingPistons => {
                        sunrise_level::spans::time("tick_moving_pistons", || {
                            crate::rng_count::in_consumer(
                                crate::rng_count::Consumer::MovingPistons,
                                || self.tick_moving_pistons(lp),
                            )
                        })?;
                    }
                    Step::BlockEntities => {
                        sunrise_level::spans::time("tick_block_entities", || {
                            crate::rng_count::in_consumer(
                                crate::rng_count::Consumer::BlockEntities,
                                || self.tick_block_entities(lp),
                            )
                        })?;
                    }
                    Step::Sculk => {
                        let _rng =
                            crate::rng_count::guard_consumer(crate::rng_count::Consumer::Sculk);
                        sunrise_level::spans::time("tick_sculk_entities", || {
                            self.tick_sculk_entities(lp)
                        });
                        sunrise_level::spans::time("tick_sculk_blocks", || {
                            self.tick_sculk_blocks(lp)
                        })?;
                    }
                    Step::BlockEntityServers => {
                        sunrise_level::spans::time("tick_block_entity_servers", || {
                            crate::rng_count::in_consumer(
                                crate::rng_count::Consumer::BlockEntityServers,
                                || self.tick_block_entity_servers(lp),
                            )
                        });
                        // A conduit's hurt teleports an enderman now (`Enderman.hurtServer`).
                        span("settle_hurt_teleports", || {
                            crate::rng_count::in_consumer(
                                crate::rng_count::Consumer::ConduitHurtTeleports,
                                || self.settle_hurt_teleports(lp),
                            )
                        })?;
                    }
                    Step::LoadEntitiesAndVehicle => {
                        sunrise_level::spans::time("spawn_loaded_entities", || {
                            self.spawn_loaded_entities(lp)
                        });
                        // The ride the player's file names, once the vehicle is in the world.
                        self.restore_root_vehicle(lp);
                    }
                    Step::ClearPendingEntities => {
                        // Entity loading follows every block entity ticker, even on a frozen level.
                        lp.common.lv.world.entities_pending.clear();
                    }
                    Step::GameTests => {
                        span("tick_game_tests", || self.tick_game_tests(lp));
                    }
                    Step::PublishBossBars => {
                        span("publish_boss_bars", || self.publish_boss_bars(lp));
                    }
                }
            }
        }
        // ChunkMap.addEntity: what add points admitted after the pass is delivered before the tick ends.
        self.lan_note_joined(lp);
        if !lp.common.lv.store.departures().released().is_empty() {
            let _ = lp.common.lv.store.departures_mut().drain_released();
        }
        if lp.common.lv.store.needs_compact() {
            let _ = lp.common.lv.store.compact();
        }
        if lp.common.lv.bodies.needs_compact() {
            let _ = lp.common.lv.bodies.compact(lp.common.lv.store.barrier());
        }
        Ok(())
    }

    /// The cart pushes, the unified entity walk, then on a running level the work vanilla leaves for after it.
    fn tick_entities(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        running: bool,
    ) -> Result<()> {
        let mut primable = Vec::new();
        if running {
            span("push_carts", || self.push_carts(lp));
            self.settle_hurt_teleports(lp)?;
            lp.pl.attack_ticks = lp.pl.attack_ticks.wrapping_add(1);
            self.refresh_gear_knockback_resistance(lp);
            lp.lv.advance_tick_pass(&mut lp.common.lv.bodies);
            if !lp.common.lv.bodies.mobs.is_empty() {
                primable = self.sulfur_cubes_adopted_explosive(lp);
            }
        }
        self.tick_entities_walk(lp, running)?;
        if running {
            let mobs_present = !lp.common.lv.bodies.mobs.is_empty();
            if mobs_present {
                self.tick_skeleton_traps(lp);
                self.villager_item_sense(lp);
                self.villager_pickups(lp);
            }
            self.deliver_walk_mob_outputs(lp)?;
            if mobs_present {
                self.finish_walk_mob_systems(lp, &primable)?;
            }
            self.tick_vehicle_watch(lp);
            self.broadcast_living_equipment_changes(lp);
            if self.common.is_logical_server() {
                span("hoppers_catch_items", || self.hoppers_catch_items(lp));
            }
            self.run_mob_residuals(lp);
            span("mods_leaves_flush", || self.native_leaves_flush(lp));
        }
        Ok(())
    }

    /// The level-wide mob systems after the walk, the outbox's late events, and the size and rider settling; skipped on a level with no mobs.
    pub(in crate::game) fn finish_walk_mob_systems(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        primable: &[(u32, i32)],
    ) -> Result<()> {
        self.tick_allays(lp);
        self.tick_pandas(lp);
        self.tick_foxes(lp);
        self.tick_dolphins(lp);
        self.tick_mob_looting(lp);
        self.tick_sniffer_server(lp);
        self.piglin_pickups(lp);
        self.sulfur_cube_pickups(lp);
        self.sulfur_cube_power_priming(lp, primable);
        let mut queued = Vec::new();
        for (_, m) in lp.common.lv.bodies.mobs.iter_mut() {
            queued.append(&mut m.outbox);
        }
        if !queued.is_empty() {
            self.handle_mob_events(lp, queued)?;
        }
        self.settle_hurt_teleports(lp)?;
        self.native_mob_sizes(lp);
        self.native_entity_sizes(lp);
        self.dismount_underwater_mob_riders(lp);
        Ok(())
    }

    /// The batches and pushes the walk's mob turns queued, delivered once the walk is over; an idle level costs no allocation.
    fn deliver_walk_mob_outputs(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) -> Result<()> {
        if !lp.lv.mob_outputs.is_empty() {
            self.deliver_pending_mob_actions(lp)?;
        }
        Ok(())
    }

    /// A running level's entity walk and its residual, for tests and the allocation probe.
    pub fn tick_mobs(&mut self, lp: &mut crate::game::server_side::ServerTurn) -> Result<()> {
        self.tick_entities(lp, true)
    }

    fn run_mob_residuals(&mut self, lp: &mut crate::game::server_side::ServerTurn) {
        for residual in MobResidual::ALL {
            match residual {
                MobResidual::Attachments => {
                    if !self.common.entity_attachments.is_empty() {
                        self.prune_entity_attachments(lp);
                    }
                }
                MobResidual::EquipmentAttributes => {
                    self.refresh_stand_and_dragon_equipment_attributes(lp);
                }
                MobResidual::Riders => self.position_rider(lp),
                MobResidual::StatCounters => self.tick_player_stat_counters(lp),
                MobResidual::Scoreboard => self.tick_scoreboard(lp),
                MobResidual::Bossbars => self.load_bossbars(),
                MobResidual::Border => self.common.player_border(&mut lp.common),
                MobResidual::BorderDamage => self.border_damage(lp),
                MobResidual::Advancements => self.tick_advancements(lp),
            }
        }
    }
}
