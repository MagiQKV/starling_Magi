use super::*;
use crate::game::lan_crafting::NO_RECORD;
use crate::game::server_side::players::{ServerPlayers, ServerPlayersRef};
use sunrise_sim::lan::{GuestRead, PlayerBodies as _, PlayerRecords as _};

fn guest_by_hint(
    guests: &sunrise_sim::lan::guest_list::GuestList,
    hint: usize,
    conn: u32,
) -> Option<&sunrise_sim::lan::guest::Guest> {
    guests
        .get(hint)
        .filter(|g| g.conn == conn)
        .or_else(|| guests.get(guests.connection_index(conn)?))
}

impl crate::game::ServerGame<'_> {
    pub(in crate::game) fn advance_guest_entity_clock(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
    ) {
        let Some(host) = self.server.lan.as_ref() else {
            return;
        };
        let Some(key) = host.hub.guest(conn).map(|g| g.player) else {
            return;
        };
        let mut players =
            ServerPlayers::new(&mut self.server.players, &mut lp.common.pl, &mut lp.pl);
        if let Some(mut body) = players.body_parts(key)
            && let Some(motion) = body.body.motion_mut()
        {
            motion.health.advance_entity_clock();
        }
    }
    pub(in crate::game::server_side) fn finish_guest_connection_level(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) {
        self.flush_guest_connection_effects(lp);
        self.flush_attachment_sync(lp);
        self.flush_native_sounds(lp);
    }
    /// Whether guest `g`'s body ticks this tick: `ServerPlayer.doTick`'s
    /// `!isSpectator() || !touchingUnloadedChunk()`. A spectator whose box,
    /// inflated by one block, reaches a chunk the level hasn't loaded skips
    /// `super.tick()` (Player.tick: its effects, death ticks, cooldowns, attack
    /// strength, inventory ticks and PlayerTickEvent.Pre/Post) and doTick's food tick
    /// and statistics; everything else the server does for it still runs.
    pub fn guest_body_ticks(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        g: GuestRead<'_>,
    ) -> bool {
        !g.spectator()
            || !touching_unloaded_chunk(g.position(), g.dimensions(), |x, z| {
                lp.common.lv.world.chunks.contains_key(&(x, z))
            })
    }
    /// `handlePlayerPositionChange` jumps from the pre-move position and yaw.
    /// A later attack packet reads the resulting velocity even before travel.
    pub fn guest_jump(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
        from: [f64; 3],
        yaw: f32,
    ) {
        self.as_player(lp, conn, |game, lp| {
            let Some(player) = lp.common.pl.player.as_mut() else {
                return;
            };
            let (position, yaw_after, ground) =
                (player.position, player.yaw, player.ground.on_ground);
            player.position = Vec3::new(from[0], from[1], from[2]);
            player.yaw = yaw;
            player.ground.on_ground = true;
            let side = server_game_side!(lp; game);
            let mut w = MotionWorld {
                side: &side,
                entities: &[],
                player,
                scene: &mut lp.common.lv.world,
                assets: &game.common.pack.assets,
                collision_binding: game.common.collision,
                resources: game.common.motion,
                game_time: game.common.level_data.game_time,
                health_rules: game.common.level_data.health_rules,
                health: &game.common.health_resources,
                tag_items: Some(server_world_items!(game)),
                damage_tags: server_damage_tags!(game),
                loop_context: &game.common.loop_context,
                damage_hooks: &game.common.damage_hooks,
                block_registries: Some(&game.common.pack.block_registries),
            };
            let _ = w.jump_from_ground();
            (w.player.position, w.player.yaw, w.player.ground.on_ground) =
                (position, yaw_after, ground);
        });
    }
    /// Only listeners pay for a guest swap; reuse the loop's resolved index.
    pub(in crate::game::server_side) fn guest_player_tick(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        gi: usize,
        conn: u32,
        hook: mod_api::HookId,
        fire: fn(&mut Self, &mut crate::game::server_side::ServerTurn, mod_api::PlayerRef),
    ) {
        if !mod_api::__private::listened(hook) {
            return;
        }
        let (Some(epoch), Some(host)) = (
            self.common.native_lifecycle.epoch(),
            self.server.lan.as_ref(),
        ) else {
            return;
        };
        let guest = &host.hub.guests[gi];
        let Some(record) = self.server.players.record_token(guest.player) else {
            return;
        };
        let player = mod_api::__private::game::player_ref(epoch, record, guest.uuid);
        let _ = self.as_player_at(lp, gi, conn, |game, lp| fire(game, lp, player));
    }
    /// `LivingEntity.checkAutoSpinAttack` for a server's copy of a Riptide
    /// spinner (it runs before `aiStep`'s countdown clears the damage): the
    /// first mob touching the player's box takes `Player.attack` with the
    /// spin's damage and the spin ends. A `ServerPlayer` is client
    /// authoritative, so its `aiStep` does not travel and both boxes vanilla
    /// passes are the current one: no sweep over the tick's moves.
    pub(in crate::game::server_side) fn server_spin_attack(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) {
        let Some(p) = lp.common.pl.player.as_ref() else {
            return;
        };
        if p.auto_spin_attack_ticks <= 0 {
            return;
        }
        let swept = p.bounds();
        let riding = self.server_acting_vehicle_id(lp);
        let lv = &lp.common.lv;
        let targets: Vec<_> = lv
            .bodies
            .mobs
            .iter()
            .filter_map(|(key, _)| {
                let base = lv.store.base(key)?;
                Some((key, base.id.get(), base.is_removed(), lv.store.bounds(key)?))
            })
            .collect();
        let Some(index) = first_spin_target(
            swept,
            riding,
            targets
                .iter()
                .map(|&(_, id, removed, bounds)| (id, removed, bounds)),
        ) else {
            return;
        };
        self.attack_mob(lp, targets[index].0);
        if let Some(p) = lp.common.pl.player.as_mut() {
            p.auto_spin_attack_ticks = 0;
            p.auto_spin_attack_dmg = 0.0;
            p.velocity = p.velocity.scale(-0.2);
        }
    }
    pub(in crate::game::server_side) fn tick_guest_connection(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
    ) {
        self.tick_guest_connection_body(lp, conn);
        if !self.on_server_trip(conn) {
            // Like the rest of doTick outside Player.tick, LOCATION also runs
            // for unloaded spectators and canceled entity ticks.
            let tick_count = {
                let players = ServerPlayersRef::new(&self.server.players, &lp.common.pl, &lp.pl);
                self.server
                    .lan
                    .as_ref()
                    .and_then(|host| {
                        host.hub
                            .guest(conn)
                            .filter(|g| host.hub.here(lp.lv.hub_level(), g))
                    })
                    .and_then(|guest| {
                        players
                            .body_view(guest.player)?
                            .body
                            .motion()
                            .map(|m| m.health.tick_count)
                    })
            };
            if tick_count.is_some_and(|tick_count| tick_count % 20 == 0) {
                let _ = self.as_player(lp, conn, |game, lp| game.trigger_location_advancement(lp));
            }
            self.guest_vehicle_movement_baseline(lp, conn);
        }
        if self
            .server
            .lan
            .as_ref()
            .is_some_and(|host| !host.hub.native_advancement_grants.is_empty())
        {
            self.run_native_advancement_grants(lp);
        }
    }
    pub(in crate::game::server_side) fn tick_guest_connection_body(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
    ) {
        let Some(host) = self.server.lan.as_ref() else {
            return;
        };
        // ServerGamePacketListenerImpl.tick: the chat and command throttlers
        // decay one a tick, dead or alive.
        let Some(play) = self.server.players.by_conn_mut(host, conn) else {
            return;
        };
        play.server.chat_spam = play.server.chat_spam.saturating_sub(1);
        play.server.command_spam = play.server.command_spam.saturating_sub(1);
        play.decay_recipe_checks();
        // commandSuggestionsProvider.tick: one answer a tick, to the latest request.
        play.server.suggestion_budget = true;
        self.guest_try_suggestions(lp, conn);
        // ServerPlayer.doTick runs the body (`super.tick()`: Player.tick,
        // where NeoForge posts PlayerTickEvent.Pre/Post) unless the player
        // is a spectator touching an unloaded chunk. Decided once, before
        // the body, as vanilla's `if` is.
        let Some((gi, body)) = self.server.lan.as_ref().and_then(|host| {
            let level = lp.lv.hub_level();
            let gi = host.hub.guests.connection_index(conn)?;
            let guest = &host.hub.guests[gi];
            let players = ServerPlayersRef::new(&self.server.players, &lp.common.pl, &lp.pl);
            let read = GuestRead::of(guest, &players)?;
            host.hub
                .here(level, guest)
                .then(|| (gi, self.guest_body_ticks(lp, read)))
        }) else {
            return;
        };
        if body {
            self.guest_player_tick(
                lp,
                gi,
                conn,
                mod_api::HookId::PlayerTickPre,
                |game, lp, player| {
                    game.native_player_tick_pre(
                        lp,
                        mod_api::__private::PlayerTickPreCall { player },
                    )
                },
            );
        }
        self.guest_sleep_tick(lp, gi, body);
        let Some(host) = self.server.lan.as_ref() else {
            return;
        };
        let key = host.hub.guests[gi].player;
        let dead = {
            let players = ServerPlayersRef::new(&self.server.players, &lp.common.pl, &lp.pl);
            let state = players.body_view(key).expect(NO_RECORD);
            state.death.dead || (state.body.health() <= 0.0 && state.death.death_canceled)
        };
        if dead {
            // LivingEntity.baseTick's tickDeath is part of the body vanilla skips.
            if body {
                self.guest_tick_death(lp, gi);
            }
            if body {
                self.guest_player_tick(
                    lp,
                    gi,
                    conn,
                    mod_api::HookId::PlayerTickPost,
                    |game, lp, player| {
                        game.native_player_tick_post(
                            lp,
                            mod_api::__private::PlayerTickPostCall { player },
                        )
                    },
                );
            }
            return;
        }
        if self.on_server_trip(conn) {
            // LivingEntity.hurt kills at once (die), whether the level
            // has loaded around the player or not: its respawn request
            // is taken as soon as it comes.
            self.guest_die(lp, gi, conn);
            if body {
                self.guest_player_tick(
                    lp,
                    gi,
                    conn,
                    mod_api::HookId::PlayerTickPost,
                    |game, lp, player| {
                        game.native_player_tick_post(
                            lp,
                            mod_api::__private::PlayerTickPostCall { player },
                        )
                    },
                );
            }
            return;
        }
        let Some(host) = self.server.lan.as_ref() else {
            return;
        };
        let Some(play) = self.server.players.by_conn_mut(host, conn) else {
            return;
        };
        // ServerGamePacketListenerImpl.tick's dropSpamThrottler.
        play.server.creative_drops = play.server.creative_drops.saturating_sub(1);
        let using = play.common.using.is_some();
        let delayed = play.common.use_delay > 0 || play.server.attack_ticks < 100;
        if using || delayed {
            let players = if using {
                self.stab_players_for(lp, conn)
            } else {
                Vec::new()
            };
            let _ = self.as_player_at(lp, gi, conn, |g, lp| {
                let outer = std::mem::replace(&mut g.server.stab_players, players);
                // Player.tick's attackStrengthTicker, part of the body.
                if body {
                    lp.pl.attack_ticks = lp.pl.attack_ticks.wrapping_add(1);
                }
                g.tick_using_server(lp);
                g.server.stab_players = outer;
                if lp.common.pl.use_delay > 0 {
                    lp.common.pl.use_delay -= 1;
                }
            });
            self.land_player_stabs(lp);
        }
        if body {
            // Player.tick's ItemCooldowns.tick, once a tick for each player
            // (the shield an axe disabled, a thrown pearl), after
            // LivingEntity.tick's use: an entry a finished use starts has 20
            // ticks left when the next tick's packets are handled, as the
            // guest's own client counts.
            let Some(host) = self.server.lan.as_mut() else {
                return;
            };
            let Some(play) = self.server.players.by_conn_mut(host, conn) else {
                return;
            };
            play.server.shield_cooldown = play.server.shield_cooldown.saturating_sub(1);
            // ServerItemCooldowns.onCooldownEnded: a finished entry is told to
            // the guest (a duration of 0 removes it).
            for group in play.common.cooldowns.tick() {
                host.hub.send_to(
                    conn,
                    &C::Cooldown(play::Cooldown {
                        group: group.to_string(),
                        duration: 0,
                    }),
                );
            }
            // Player.tick: a different main-hand item resets the attack
            // strength (its modifiers come with detectEquipmentUpdates below).
            let held = sunrise_gameplay_common::game::held_items::held_attack_item(
                &play.common.inventory,
                play.common.selected,
            );
            if play.server.attack_item.as_ref() != held {
                play.server.attack_ticks = 0;
                play.server.attack_item = held.cloned();
            }
        }
        // LivingEntity.tick's detectEquipmentUpdates, part of the body: after the
        // item use above and before aiStep's travel and updatePlayerPose, so a new
        // scale modifier rebuilds the box this tick.
        if body {
            self.detect_guest_equipment_updates(lp, gi, conn);
        }
        self.guest_server_tick(lp, conn, body);
        let Some(host) = self.server.lan.as_mut() else {
            return;
        };
        let Some(gi) = host
            .hub
            .guests
            .connection_index(conn)
            .filter(|&i| host.hub.here(lp.lv.hub_level(), &host.hub.guests[i]))
        else {
            return;
        };
        let sleeping = ServerPlayersRef::new(&self.server.players, &lp.common.pl, &lp.pl)
            .mode_view(host.hub.guests[gi].player)
            .expect(NO_RECORD)
            .is_sleeping();
        // ServerPlayer.doTick's updateScoreForCriteria: the health, food,
        // armor, experience and level objectives follow the guest.
        let Some(play) = self.server.players.by_conn_mut(host, conn) else {
            return;
        };
        let mut recorded = std::mem::take(&mut play.server.score_recorded);
        let _ = self.as_player_at(lp, gi, conn, |g, lp| {
            // Exercise a panic in a normal borrowed tick, not in player placement.
            crate::game::dedicated::crash_fixture("guest", || {
                let only = std::env::var("SUNRISE_CRASH_FIXTURE_GUEST").ok();
                g.server.lan.as_ref().is_some_and(|host| {
                    host.hub.guest(conn).is_some_and(|guest| {
                        guest.placed && only.as_deref().is_none_or(|name| guest.name == name)
                    })
                })
            });
            // Player.aiStep's Inventory.tick and doTick's statistics are the body's.
            if body {
                g.tick_maps(lp);
                g.tick_lodestone_compasses(lp);
                g.native_inventory_ticks(lp);
                g.count_tick_stats(lp, sleeping);
            }
            g.record_player_scores(lp, &mut recorded);
        });
        if let Some(host) = self.server.lan.as_ref()
            && let Some(play) = self.server.players.by_conn_mut(host, conn)
        {
            play.server.score_recorded = recorded;
        }
        self.lan_map_updates(lp, conn);
        // A hand-over freezes this player's inventory until its record is released.
        if self
            .server
            .lan
            .as_ref()
            .is_some_and(|host| host.hub.guests[gi].handover.is_none())
        {
            self.guest_pickups(lp, gi);
            self.guest_arrows(lp, gi);
            self.guest_orbs(lp, gi);
        }
        self.guest_die(lp, gi, conn);
        if body {
            self.guest_player_tick(
                lp,
                gi,
                conn,
                mod_api::HookId::PlayerTickPost,
                |game, lp, player| {
                    game.native_player_tick_post(
                        lp,
                        mod_api::__private::PlayerTickPostCall { player },
                    )
                },
            );
        }
    }

    /// `LivingEntity.detectEquipmentUpdates` for a guest's body tick: per changed slot the hook and `last_equipment`, then attributes, then the trackers' hand swap or `SetEquipment`.
    fn detect_guest_equipment_updates(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        gi: usize,
        conn: u32,
    ) {
        use crate::game::native_mobs::{
            equipment_stack_matches, guest_equipment_changed, guest_equipment_slot,
            store_equipment_history,
        };

        let Some((entity_id, changed)) = self.server.lan.as_ref().and_then(|host| {
            let level = lp.lv.hub_level();
            let g =
                guest_by_hint(&host.hub.guests, gi, conn).filter(|g| host.hub.here(level, g))?;
            let play = self.server.players.get(g.player)?;
            let last = play.server.last_equipment.as_deref();
            Some((
                g.entity_id as u32,
                guest_equipment_changed(play.view(), last),
            ))
        }) else {
            return;
        };
        if !changed {
            return;
        }
        let mut changes = crate::game::server_side::living_attributes::EquipmentChanges::default();
        for slot in sunrise_core::equipment_slot::EquipmentSlot::ALL {
            let living = self
                .living_equipment_notify_epoch()
                .zip(mod_api::EntityId::new(entity_id))
                .map(|(epoch, id)| {
                    mod_api::LivingRef::new(mod_api::EntityRef::new(
                        epoch,
                        id,
                        mod_api::Incarnation::ENTITY,
                    ))
                });
            let index = slot as usize;
            let (from, to) = {
                let Some(host) = self.server.lan.as_ref() else {
                    return;
                };
                let Some(g) = guest_by_hint(&host.hub.guests, gi, conn)
                    .filter(|g| host.hub.here(lp.lv.hub_level(), g))
                else {
                    break;
                };
                let Some(play) = self.server.players.get_mut(g.player) else {
                    return;
                };
                let current = guest_equipment_slot(play.view(), slot);
                let prev = play
                    .server
                    .last_equipment
                    .as_deref()
                    .and_then(|last| last[index].as_ref());
                if equipment_stack_matches(current, prev) {
                    continue;
                }
                let to = current.cloned();
                let from = play
                    .server
                    .last_equipment
                    .as_deref_mut()
                    .and_then(|last| last[index].take());
                if living.is_none() {
                    changes.record(slot, from, to.clone());
                    store_equipment_history(&mut play.server.last_equipment, index, to);
                    continue;
                }
                (from, to)
            };
            if let Some(living) = living {
                self.dispatch_living_equipment_change(lp, living, slot, from.as_ref(), to.as_ref());
                changes.record(slot, from, to.clone());
                if let Some(host) = self.server.lan.as_ref()
                    && let Some(play) = self.server.players.by_conn_mut(host, conn)
                {
                    store_equipment_history(&mut play.server.last_equipment, index, to);
                }
            }
        }
        if changes.is_empty() {
            return;
        }
        if let Some(gi) = self.server.lan.as_ref().and_then(|host| {
            let gi = host.hub.guests.connection_index(conn)?;
            host.hub
                .here(lp.lv.hub_level(), &host.hub.guests[gi])
                .then_some(gi)
        }) {
            let _ = self.as_player_at(lp, gi, conn, |g, lp| g.put_equipment_modifiers(lp));
        }
        let Some(host) = self.server.lan.as_mut() else {
            return;
        };
        let level = lp.lv.hub_level();
        if let Some(id) = guest_by_hint(&host.hub.guests, gi, conn)
            .filter(|g| host.hub.here(level, g))
            .map(|g| g.entity_id)
        {
            changes.send(&mut host.hub, level, id);
        }
    }
    /// Tick each connection once, in hub order. Resolve its level at dispatch
    /// time: a preceding player tick can move a later player to another level.
    /// `across_levels` is false for standalone ticks of the level in place.
    pub fn tick_guest_connections(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        across_levels: bool,
    ) -> sunrise_game_data::Result<()> {
        self.tick_guest_connections_inner(lp, across_levels)
    }
    pub(in crate::game::server_side) fn tick_guest_connections_inner(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        across_levels: bool,
    ) -> sunrise_game_data::Result<()> {
        #[derive(Default)]
        struct GuestConnSpans {
            sim: sunrise_level::spans::SpanTotal,
            sync: sunrise_level::spans::SpanTotal,
        }
        impl Drop for GuestConnSpans {
            fn drop(&mut self) {
                std::mem::take(&mut self.sim).record("lan_guest_sim");
                std::mem::take(&mut self.sync).record("lan_guest_sync");
            }
        }
        let Some(host) = self.server.lan.as_ref() else {
            return Ok(());
        };
        let mut spans = GuestConnSpans::default();
        let level = lp.lv.hub_level();
        let conns: Vec<_> = host
            .hub
            .guests
            .iter()
            // hasClientLoaded gates incoming actions, not ServerPlayer.doTick.
            .filter(|g| {
                if across_levels {
                    g.placed && g.participates_in_player_simulation()
                } else {
                    host.hub.here(level, g)
                }
            })
            .map(|g| g.conn)
            .collect();
        if !across_levels {
            for conn in conns {
                let Some(dim) = self
                    .server
                    .lan
                    .as_ref()
                    .and_then(|host| host.hub.guest(conn))
                    .and_then(|g| Dim::try_from_id(&g.dimension))
                else {
                    continue;
                };
                if dim != lp.common.lv.dim() {
                    continue;
                }
                let sample = sunrise_level::spans::SpanTotal::start_wall();
                self.tick_guest_connection(lp, conn);
                spans.sim.add_wall_sample(sample);
            }
            return Ok(());
        }
        let mut i = 0;
        while i < conns.len() {
            let Some(dim) = self
                .server
                .lan
                .as_ref()
                .and_then(|host| host.hub.guest(conns[i]))
                .and_then(|g| Dim::try_from_id(&g.dimension))
            else {
                i += 1;
                continue;
            };
            let id = crate::game::server_side::levels::LevelId::loaded(lp, self, dim)
                .ok_or(crate::game::server_side::levels::NotEntered::Stale)?;
            self.run_in_level(lp, id, |g, lp| {
                let collision = (
                    g.placed_moving_colliders(lp),
                    g.common.collision_parts(&lp.common),
                );
                while i < conns.len() {
                    let conn = conns[i];
                    let Some(guest_dim) = g
                        .server
                        .lan
                        .as_ref()
                        .and_then(|host| host.hub.guest(conn))
                        .and_then(|guest| Dim::try_from_id(&guest.dimension))
                    else {
                        i += 1;
                        continue;
                    };
                    if guest_dim != dim {
                        break;
                    }
                    i += 1;
                    let sample = sunrise_level::spans::SpanTotal::start_wall();
                    sunrise_world::moving_colliders::in_level(collision.0.clone(), || {
                        sunrise_sim::block_contact::in_level(g.common.tick, Some(dim.id()), || {
                            g.tick_guest_connection(lp, conn);
                        });
                    });
                    g.drain_entity_inside(lp);
                    spans.sim.add_wall_sample(sample);
                    if let Some(host) = g.server.lan.as_mut() {
                        let sample = sunrise_level::spans::SpanTotal::start_wall();
                        host.hub.sync_guest_after_tick(
                            lp.lv.hub_level(),
                            conn,
                            &mut ServerPlayers::new(
                                &mut g.server.players,
                                &mut lp.common.pl,
                                &mut lp.pl,
                            ),
                        );
                        spans.sync.add_wall_sample(sample);
                    }
                }
                let sample = sunrise_level::spans::SpanTotal::start_wall();
                g.finish_guest_connection_level(lp);
                spans.sync.add_wall_sample(sample);
                drop(collision);
            })?;
        }
        Ok(())
    }
    #[cfg(any(test, feature = "test-support"))]
    pub fn tick_guests_inner(&mut self, lp: &mut crate::game::server_side::ServerTurn) {
        self.tick_level_guests_inner(lp);
        self.tick_guest_connections_inner(lp, false).unwrap();
    }
    /// The level path: `ServerLevel.tick` calls `ServerPlayer.tick` before the
    /// server starts its connection ticks.
    pub fn tick_level_guests(&mut self, lp: &mut crate::game::server_side::ServerTurn) {
        self.tick_level_guests_inner(lp);
    }
    pub(in crate::game) fn tick_level_guests_inner(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) {
        #[derive(Default)]
        struct LevelGuestSpans {
            turns: sunrise_level::spans::SpanTotal,
            sync: sunrise_level::spans::SpanTotal,
        }
        impl Drop for LevelGuestSpans {
            fn drop(&mut self) {
                std::mem::take(&mut self.turns).record("lan_guests_turns");
                std::mem::take(&mut self.sync).record("lan_guests_sync");
            }
        }
        struct SampleGuard<'a> {
            total: &'a mut sunrise_level::spans::SpanTotal,
            sample: Option<std::time::Instant>,
        }
        impl Drop for SampleGuard<'_> {
            fn drop(&mut self) {
                self.total.add_wall_sample(self.sample.take());
            }
        }
        let mut spans = LevelGuestSpans::default();
        // `EntityEvent.Size` for the poses the guests' moves set since the last tick.
        self.native_guest_sizes(lp);
        let Some(host) = self.server.lan.as_mut() else {
            return;
        };
        let level = lp.lv.hub_level();
        Self::sync_hub_mod_flags(&mut host.hub);
        let here: Vec<_> = host
            .hub
            .guests
            .iter()
            .filter(|g| host.hub.here(level, g))
            .map(|g| (g.conn, g.player))
            .collect();
        let turns: Vec<_> = here
            .into_iter()
            .map(|(conn, key)| (conn, self.server_player_vehicle_id(lp, key).is_some()))
            .collect();
        // A passenger's Entity.commonTick precedes its rideTick and cannot
        // be canceled by the ride tick's EntityTickEvent.Pre.
        {
            let _turn_guard = SampleGuard {
                total: &mut spans.turns,
                sample: sunrise_level::spans::SpanTotal::start_wall(),
            };
            for &(conn, passenger) in &turns {
                if self.on_server_trip(conn) {
                    continue;
                }
                let Some(host) = self.server.lan.as_ref() else {
                    return;
                };
                if let Some(play) = self.server.players.by_conn_mut(host, conn) {
                    play.server.level_up_sound.tick();
                }
                if passenger {
                    self.advance_guest_entity_clock(lp, conn);
                }
            }
            self.apply_guest_camera_requests(lp);
        }
        self.common.creatures.canceled_players.clear();
        let mut round = self.native_tick_round(lp);
        // For a root player the common tick is part of the cancellable round,
        // even for a spectator touching an unloaded chunk. Each guest's Pre,
        // ServerPlayer.tick work, and Post bracket that guest individually.
        for &(conn, passenger) in &turns {
            let entity_id = {
                let mut turn_guard = Some(SampleGuard {
                    total: &mut spans.turns,
                    sample: sunrise_level::spans::SpanTotal::start_wall(),
                });
                let Some(entity_id) = self.server.lan.as_ref().and_then(|host| {
                    let g = host.hub.guest(conn).filter(|g| host.hub.here(level, g))?;
                    Some(g.entity_id as u32)
                }) else {
                    continue;
                };
                if round.pre()
                    && !self.native_tick_pre_one(
                        lp,
                        &mut round,
                        entity_id,
                        sunrise_gameplay_common::game::native_ticks::PLAYER,
                    )
                {
                    self.common.creatures.canceled_players.push(conn);
                    continue;
                }
                if self.server.lan.as_ref().is_none_or(|host| {
                    host.hub
                        .guest(conn)
                        .is_none_or(|g| !host.hub.here(level, g))
                }) {
                    continue;
                }
                crate::game::record_turn!(
                    lp.common.lv.dim(),
                    entity_id,
                    sunrise_gameplay_common::game::native_ticks::PLAYER,
                    self.server
                        .lan
                        .as_ref()
                        .and_then(|host| host.hub.guest(conn))
                        .and_then(|g| self.server_player_vehicle_id(lp, g.player))
                );
                if !passenger && !self.on_server_trip(conn) {
                    self.advance_guest_entity_clock(lp, conn);
                }
                self.tick_guest_camera_one(lp, conn);
                self.lan_merchant_tick_one(lp, conn);
                self.lan_station_tick_one(lp, conn);
                self.lan_table_tick_one(lp, conn);
                self.lan_mod_crafting_tick_one(lp, conn);
                self.lan_menu_links_tick_one(lp, conn);
                self.lan_container_tick_one(lp, conn);
                self.tick_lan_mount_menu_one(lp, conn);
                self.announce_guest_advancements();
                // A player waiting for a teleport destination cannot dig there yet.
                if !self.on_server_trip(conn)
                    && let Some(host) = self.server.lan.as_mut()
                    && let Some(gi) = host
                        .hub
                        .guests
                        .connection_index(conn)
                        .filter(|&i| host.hub.here(level, &host.hub.guests[i]))
                {
                    if let Some((pos, _)) = self
                        .server
                        .players
                        .by_conn(host, conn)
                        .and_then(|play| play.server.digging)
                        && self
                            .common
                            .res
                            .facts()
                            .is_air(lp.common.lv.world.block(pos[0], pos[1], pos[2]))
                        && let Some(play) = self.server.players.by_conn_mut(host, conn)
                    {
                        play.server.digging = None;
                        play.common.mining = None;
                    }
                    let (digging, busy) =
                        self.server
                            .players
                            .by_conn(host, conn)
                            .map_or((None, false), |play| {
                                (
                                    play.server.digging,
                                    play.common.mining.is_some() || play.server.destroy_delay > 0,
                                )
                            });
                    if digging.is_some() || busy {
                        let _ = self.as_player_at(lp, gi, conn, |g, lp| {
                            if let Some((pos, face)) = digging {
                                g.server.forced_hit = Some(Hit {
                                    pos,
                                    face,
                                    point: [
                                        f64::from(pos[0]) + 0.5,
                                        f64::from(pos[1]) + 0.5,
                                        f64::from(pos[2]) + 0.5,
                                    ],
                                    inside: false,
                                });
                            }
                            let _ = g.tick_mining(lp);
                            g.server.forced_hit = None;
                        });
                        // A dig whose mining ended has nothing left to tick. A guest who
                        // turned creative keeps its begun dig: `ServerPlayerGameMode.tick`
                        // goes on advancing its feedback whatever the mode (#7119).
                        if digging.is_some()
                            && let Some(host) = self.server.lan.as_ref()
                            && let Some(play) = self.server.players.by_conn_mut(host, conn)
                            && play.common.mining.is_none()
                        {
                            play.server.digging = None;
                        }
                    }
                    self.guest_delayed_destroy(lp, conn);
                    self.guest_dig_feedback(lp, conn);
                    let _ = self.as_player(lp, conn, |g, lp| {
                        if let Some(player) = lp.common.pl.player.as_mut() {
                            player.health.advance_damage_cooldown();
                        }
                        // ServerPlayer.tick: the TICK and LEVITATION triggers,
                        // player attributes, then PlayerAdvancements.flushDirty.
                        g.tick_level_advancements(lp);
                        g.update_player_attributes(lp);
                    });
                    drop(turn_guard.take());
                    let sync_sample = sunrise_level::spans::SpanTotal::start_wall();
                    if let Some(host) = self.server.lan.as_mut() {
                        host.hub.flush_progress(
                            level,
                            conn,
                            &mut crate::game::server_side::players::ServerPlayers::new(
                                &mut self.server.players,
                                &mut lp.common.pl,
                                &mut lp.pl,
                            ),
                        );
                        if !host.hub.native_advancement_grants.is_empty() {
                            self.run_native_advancement_grants(lp);
                        }
                    }
                    if let Some(host) = self.server.lan.as_mut()
                        && let Some(gi) = host.hub.guests.connection_index(conn)
                        && host.hub.here(level, &host.hub.guests[gi])
                        && host.hub.guests[gi].post_effects_dirty
                    {
                        host.hub.send_post_effects(
                            gi,
                            &crate::game::server_side::players::ServerPlayersRef::new(
                                &self.server.players,
                                &lp.common.pl,
                                &lp.pl,
                            ),
                        );
                    }
                    spans.sync.add_wall_sample(sync_sample);
                }
                entity_id
            };
            if round.post() {
                let sample = sunrise_level::spans::SpanTotal::start_wall();
                self.native_tick_post_one(
                    lp,
                    &round,
                    entity_id,
                    sunrise_gameplay_common::game::native_ticks::PLAYER,
                );
                spans.turns.add_wall_sample(sample);
            }
        }
        let sample = sunrise_level::spans::SpanTotal::start_wall();
        self.announce_guest_advancements();
        // Entity.rideTick positions the rider after its tick (and after Post).
        // Canceling the tick does not stop this.
        for (conn, passenger) in turns {
            if passenger && !self.on_server_trip(conn) {
                self.guest_vehicle_tick(lp, conn);
            }
        }
        spans.turns.add_wall_sample(sample);
    }
}

#[cfg(any(test, feature = "test-support"))]
#[path = "tests/building_cache_server.rs"]
pub mod building_cache_tests;

use sunrise_gameplay_common::game::native_hooks::base::GameHooks as _;

use sunrise_gameplay_common::game::native_ticks::NativeTicksGameExt1 as _;
