//! The level tick: what `Game::tick` runs after the local player's own update (`tick_world`),
//! and the mob batch inside it (`tick_mobs`). Entities other than mobs tick from their own files;
//! `ordered_tick.rs` interleaves orbs, primed TNT and falling blocks by join order.
use super::tick_schedule::{LEGACY_LEVEL_SCHEDULE, LegacyPhase, LegacyStep};
use super::*;

impl crate::game::ServerGame<'_> {
    /// What the tick runs after the local player's own update: effects, the
    /// world's entities and blocks, and the network hub.
    pub fn tick_world(&mut self, running: bool) -> Result<()> {
        let mut sent = None;
        for phase in LEGACY_LEVEL_SCHEDULE {
            let steps = match phase {
                LegacyPhase::Always(steps) => steps,
                LegacyPhase::Running(steps) if running => steps,
                LegacyPhase::Frozen(steps) if !running => steps,
                _ => continue,
            };
            for &step in *steps {
                match step {
                    LegacyStep::PrepareLevel => {
                        span("mods_joins_flush", || self.native_joins_flush(false, 0));
                        span("share_spawn_conditions", || self.share_spawn_conditions());
                        sunrise_sim::mobs::sulfur_cube::set_tnt_explodes(
                            self.common
                                .ui
                                .rules
                                .bool_at(sunrise_game_data::gamerules::vanilla::TNT_EXPLODES),
                        );
                        self.update_chunk_tickets();
                        self.score_destroyed_entities();
                    }
                    LegacyStep::Effects => {
                        sunrise_level::spans::time("tick_effects", || self.tick_effects(running));
                    }
                    LegacyStep::PlayerUsing => {
                        self.server.shield_cooldown = self.server.shield_cooldown.saturating_sub(1);
                        self.common.cooldowns.tick();
                        sunrise_level::spans::time("tick_using", || {
                            crate::rng_count::in_consumer(
                                crate::rng_count::Consumer::PlayerUsing,
                                || self.tick_using_server(),
                            )
                        });
                    }
                    LegacyStep::PostprocessChunks => {
                        sunrise_level::spans::time("postprocess_chunks", || {
                            self.postprocess_chunks()
                        })?;
                    }
                    LegacyStep::Blocks => {
                        sunrise_level::spans::time("tick_lan_packets", || {
                            crate::rng_count::in_consumer(
                                crate::rng_count::Consumer::LanPackets,
                                || self.tick_lan_packets(),
                            )
                        });
                        sent = sunrise_level::spans::time("tick_blocks", || self.tick_blocks())?;
                        span("mods_joins_flush", || self.native_joins_flush(false, 0));
                    }
                    LegacyStep::DragonFight => {
                        if self.owns_fight(self.common.dim) && self.fight_ticks() {
                            span("tick_dragon_fight", || self.tick_fight());
                            span("mods_joins_flush", || self.native_joins_flush(false, 0));
                        }
                    }
                    LegacyStep::MarkLanUpdates => {
                        span("lan_mark_synced", || self.lan_mark_synced());
                    }
                    LegacyStep::EntityTickCutoff => {
                        self.server.ticked_entities_through = self.server.next_entity;
                    }
                    LegacyStep::SaveFrozenChunks => {
                        span("save_chunks_eagerly", || self.save_chunks_eagerly());
                    }
                    LegacyStep::BeginOrderedTicks => {
                        self.begin_ordered_ticks();
                    }
                    LegacyStep::Paintings => {
                        sunrise_level::spans::time("tick_paintings", || self.tick_paintings());
                    }
                    LegacyStep::ItemFrames => {
                        sunrise_level::spans::time("tick_item_frames", || self.tick_item_frames());
                    }
                    LegacyStep::ExplicitKnots => {
                        self.tick_explicit_knots();
                    }
                    LegacyStep::SummonedEyes => {
                        self.tick_summoned_eyes();
                    }
                    LegacyStep::OrderedBefore(batch) => {
                        self.ordered_before(batch)?;
                    }
                    LegacyStep::ArmorStands => {
                        sunrise_level::spans::time("tick_armor_stands", || {
                            self.begin_armor_stand_ticks()
                        })?;
                    }
                    LegacyStep::Cushions => {
                        sunrise_level::spans::time("tick_cushions", || self.tick_cushions());
                    }
                    LegacyStep::VehiclePortals => {
                        span("portal_arrivals", || self.land_portal_arrivals());
                        span("vehicle_portals", || self.handle_vehicle_portals());
                    }
                    LegacyStep::Boats => {
                        sunrise_level::spans::time("tick_boats", || self.tick_boats());
                    }
                    LegacyStep::Carts => {
                        sunrise_level::spans::time("tick_carts", || self.tick_carts());
                    }
                    LegacyStep::VehicleWatch => {
                        self.tick_vehicle_watch();
                    }
                    LegacyStep::Thunder => {
                        let from = self.lan_synced_from();
                        sunrise_level::spans::time("tick_thunder", || {
                            crate::rng_count::in_consumer(
                                crate::rng_count::Consumer::Thunder,
                                || self.tick_thunder(),
                            )
                        });
                        self.lan_synced_since(from);
                    }
                    LegacyStep::Lecterns => {
                        sunrise_level::spans::time("tick_lecterns", || self.tick_lecterns());
                    }
                    LegacyStep::MapsAndCompasses => {
                        sunrise_level::spans::time("tick_maps", || self.tick_maps());
                        self.tick_lodestone_compasses();
                    }
                    LegacyStep::Bolts => {
                        sunrise_level::spans::time("tick_bolts", || self.server_tick_bolts());
                    }
                    LegacyStep::Fishing => {
                        sunrise_level::spans::time("tick_fishing", || self.tick_fishing());
                    }
                    LegacyStep::Tridents => {
                        sunrise_level::spans::time("tick_tridents", || self.tick_tridents());
                    }
                    LegacyStep::Rockets => {
                        sunrise_level::spans::time("tick_rockets", || self.tick_rockets());
                    }
                    LegacyStep::OminousItemSpawners => {
                        sunrise_level::spans::time("tick_ominous_item_spawners", || {
                            self.tick_ominous_item_spawners()
                        });
                    }
                    LegacyStep::HandleEntityPortals => {
                        sunrise_level::spans::time("entity_portals", || {
                            self.handle_entity_portals();
                            self.handle_end_gateway_portals();
                        });
                    }
                    LegacyStep::Items => {
                        sunrise_level::spans::time("tick_items", || self.tick_items());
                    }
                    LegacyStep::AfterItems => {
                        if self.common.is_logical_server() {
                            span("hoppers_catch_items", || self.hoppers_catch_items());
                        }
                        // Merged, burnt, despawned or picked up.
                        span("mods_leaves_flush", || self.native_leaves_flush());
                        span("mods_joins_flush", || self.native_joins_flush(false, 0));
                        sunrise_level::spans::time("touch_arrows", || self.touch_arrows());
                    }
                    LegacyStep::LoadEntitiesAndVehicle => {
                        sunrise_level::spans::time("spawn_loaded_entities", || {
                            self.spawn_loaded_entities()
                        });
                        // The ride the player's file names, once the vehicle is in the world.
                        self.restore_root_vehicle();
                    }
                    LegacyStep::Mobs => {
                        sunrise_level::spans::time("tick_mobs", || self.tick_mobs())?;
                        // Dead, despawned or gone into a hive.
                        span("mods_leaves_flush", || self.native_leaves_flush());
                    }
                    LegacyStep::ContainerViewers => {
                        sunrise_level::spans::time("recheck_golem_openers", || {
                            self.recheck_golem_openers()
                        });
                        span("mod_viewers", || self.tick_mod_container_viewers());
                    }
                    LegacyStep::General => {
                        sunrise_level::spans::time("tick_general", || self.tick_general())?;
                    }
                    LegacyStep::OrderedRemainder => {
                        self.run_ordered_ticks(sunrise_sim::join_seq::JoinSeq::MAX, false)?;
                    }
                    LegacyStep::Experience => {
                        sunrise_level::spans::time("tick_experience", || self.tick_experience());
                        // Merged, despawned or picked up.
                        span("mods_leaves_flush", || self.native_leaves_flush());
                    }
                    LegacyStep::ResolveEntityPortals => {
                        sunrise_level::spans::time("entity_portals", || {
                            self.find_entity_portals();
                            self.resolve_arrivals();
                        });
                    }
                    LegacyStep::FlushEntityChanges => {
                        span("mods_joins_flush", || self.native_joins_flush(false, 0));
                        span("mods_leaves_flush", || self.native_leaves_flush());
                    }
                    LegacyStep::PublishLan => {
                        // Hold block changes made after the block broadcast until the next tick (#8430).
                        if let Some(sent_blocks) = sent
                            && let Some(log) = self.common.world.block_log.as_mut()
                        {
                            self.common.world.block_log_held =
                                log.split_off(sent_blocks.min(log.len()));
                        }
                        sunrise_level::spans::time("tick_lan", || self.tick_lan(false));
                        let held = std::mem::take(&mut self.common.world.block_log_held);
                        if let Some(log) = self.common.world.block_log.as_mut() {
                            log.extend(held);
                        }
                    }
                    LegacyStep::Sleep => {
                        sunrise_level::spans::time("tick_sleep", || self.tick_sleep());
                        span("sleep_status", || self.announce_sleep_status());
                        span("sleep_status", || self.free_left_beds());
                    }
                    LegacyStep::End => {
                        sunrise_level::spans::time("tick_end", || self.tick_end())?;
                        sunrise_level::spans::time("end_gateways", || {
                            self.find_end_gateway_portals();
                            self.resolve_end_gateway_arrivals()
                        })?;
                        span("end_gateways", || self.keep_gateway_destinations());
                    }
                    LegacyStep::OrderedLate => {
                        self.run_ordered_ticks(sunrise_sim::join_seq::JoinSeq::MAX, true)?;
                    }
                    LegacyStep::LateWindPushes => {
                        span("late_wind_pushes", || self.apply_late_wind_pushes());
                    }
                    LegacyStep::AdvanceOrderedLateCutoff => {
                        // Preserve the late-pass boundary on frozen ticks too.
                        self.server.ordered.late_from = sunrise_sim::join_seq::JoinSeq::upcoming();
                    }
                    LegacyStep::MovingPistons => {
                        sunrise_level::spans::time("tick_moving_pistons", || {
                            crate::rng_count::in_consumer(
                                crate::rng_count::Consumer::MovingPistons,
                                || self.tick_moving_pistons(),
                            )
                        })?;
                    }
                    LegacyStep::BlockEntities => {
                        sunrise_level::spans::time("tick_block_entities", || {
                            crate::rng_count::in_consumer(
                                crate::rng_count::Consumer::BlockEntities,
                                || self.tick_block_entities(),
                            )
                        })?;
                    }
                    LegacyStep::Sculk => {
                        let _rng =
                            crate::rng_count::guard_consumer(crate::rng_count::Consumer::Sculk);
                        sunrise_level::spans::time("tick_sculk_entities", || {
                            self.tick_sculk_entities()
                        });
                        sunrise_level::spans::time("tick_sculk_blocks", || {
                            self.tick_sculk_blocks()
                        })?;
                    }
                    LegacyStep::BlockEntityServers => {
                        sunrise_level::spans::time("tick_block_entity_servers", || {
                            crate::rng_count::in_consumer(
                                crate::rng_count::Consumer::BlockEntityServers,
                                || self.tick_block_entity_servers(),
                            )
                        });
                        // A conduit's hurt teleports an enderman now (`Enderman.hurtServer`).
                        span("settle_hurt_teleports", || {
                            crate::rng_count::in_consumer(
                                crate::rng_count::Consumer::ConduitHurtTeleports,
                                || self.settle_hurt_teleports(),
                            )
                        })?;
                    }
                    LegacyStep::ClearPendingEntities => {
                        // Entity loading follows every block entity ticker, even on a frozen level.
                        self.common.world.entities_pending.clear();
                    }
                    LegacyStep::GameTests => {
                        span("tick_game_tests", || self.tick_game_tests());
                    }
                    LegacyStep::PublishBossBars => {
                        span("publish_boss_bars", || self.publish_boss_bars());
                    }
                    LegacyStep::LanNoteJoined => {
                        sunrise_level::spans::time("lan_note_joined", || self.lan_note_joined());
                    }
                }
            }
        }
        Ok(())
    }

    pub fn tick_mobs(&mut self) -> Result<()> {
        self.tick_creatures()?;
        if !self.common.entity_attachments.is_empty() {
            self.prune_entity_attachments();
        }
        self.refresh_stand_and_dragon_equipment_attributes();
        self.position_rider();
        self.tick_player_stat_counters();
        self.tick_scoreboard();
        self.load_bossbars();
        self.common.player_border();
        self.border_damage();
        self.tick_advancements();
        Ok(())
    }
}

use sunrise_gameplay_common::game::mounts_common::MountsCommonGameExt1 as _;
