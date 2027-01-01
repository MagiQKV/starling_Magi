use super::*;
use sunrise_sim::lan::{PlayerBodies as _, PlayerProgress as _, PlayerRecords as _};

/// `computeNextAutosaveInterval`'s arithmetic: `Math.max(100, (int)(rate * 300.0F))`.
pub fn autosave_interval(rate: f32) -> i64 {
    i64::from((rate * 300.0) as i32).max(100)
}

impl crate::game::ServerGame<'_> {
    pub(in crate::game) fn finish_player_autosaves(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        wait: bool,
    ) -> Result<bool> {
        let saved = self
            .server
            .session
            .0
            .autosaves()
            .map_or_else(Vec::new, |writer| writer.completed(wait));
        if !saved.is_empty()
            && let Some(directory) = self.with_world_dir(sunrise_sim::lan::playerdata::directory)
        {
            for player in saved {
                self.native_player_save_to_file(lp, player.uuid, &player.name, &directory);
            }
        }
        self.server
            .session
            .0
            .autosaves()
            .map_or(Ok(true), |writer| writer.writes_finished())
    }
    /// `MinecraftServer.computeNextAutosaveInterval`: three hundred seconds
    /// of ticks at the rate the server runs at now - its measured rate while
    /// a `/tick sprint` runs - never fewer than a hundred.
    pub(in crate::game) fn next_autosave_interval(&self) -> i64 {
        let rate = if self.common.clock.sprinting() {
            1.0e9 / (self.common.clock.average_nanos() + 1) as f32
        } else {
            self.common.clock.rate()
        };
        autosave_interval(rate)
    }

    /// `ServerTickRateManager.setTickRate`: set the rate, run the hook and autosave
    /// adjustment, then send the current ticking state to clients.
    pub(in crate::game) fn set_tick_rate(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        rate: f32,
    ) -> bool {
        if !self.is_logical_server() || !rate.is_finite() {
            let mod_id = mod_api::content::crash::current_native_mod().unwrap_or("unknown");
            log::warn!(
                "mod {mod_id}: set_tick_rate refused {rate}: requires a finite rate on the logical server"
            );
            return false;
        }
        self.common.clock.set_rate(rate);
        self.on_tick_rate_changed(lp);
        // A listener can retune the clock, so send its state after the notification.
        if let Some(host) = &mut self.server.lan {
            host.hub
                .send_ticking_state(self.common.clock.rate(), self.common.clock.frozen());
        }
        true
    }

    /// `MinecraftServer.onTickRateChanged`: mods hear of it, then a rate that
    /// asks for a shorter wait than the one already running shortens it.
    pub(in crate::game) fn on_tick_rate_changed(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) {
        if self.is_logical_server() {
            self.native_server_tick_rate_changed(lp);
        }
        let interval = self.next_autosave_interval();
        if interval < self.server.ticks_until_autosave {
            self.server.ticks_until_autosave = interval;
        }
    }
    pub fn save_game_metadata(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) -> Result<()> {
        let owner_saved = self.save_placed_players(lp);
        self.save_world_metadata(lp, owner_saved)
    }

    /// The guests an autosave writes, each with its ride's `RootVehicle` read in its own level (`saveParentVehicle` runs on every save).
    fn guests_to_autosave(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) -> sunrise_level::fast_hash::FxHashMap<u128, Option<sunrise_core::nbt::Tag>> {
        // LOOKUP
        let Some(host) = self.server.lan.as_ref() else {
            return Default::default();
        };
        let owner = host.owner.as_ref().map(|owner| owner.uuid);
        let saving: Vec<_> = host
            .hub
            .guests
            .iter()
            .filter(|g| {
                g.placed
                    && g.participates_in_player_simulation()
                    && !g.released
                    && Some(g.uuid) != owner
                    && !self.server.crash_save.excludes(g.conn)
            })
            .map(|g| (g.uuid, g.player, g.dimension.clone()))
            .collect();
        saving
            .into_iter()
            .map(|(uuid, key, dim)| (uuid, self.guest_root_vehicle(lp, key, &dim)))
            .collect()
    }

    pub(in crate::game) fn sync_owner_persistent_fields(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) {
        let owner_key = self.server.lan.as_ref().and_then(|host| {
            let uuid = host.owner.as_ref()?.uuid;
            host.hub
                .guests
                .iter()
                .find(|g| g.uuid == uuid)
                .map(|g| g.player)
        });
        self.sync_owner_persistent_fields_for(lp, owner_key);
    }

    pub(in crate::game) fn sync_owner_persistent_fields_for(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        owner_key: Option<sunrise_sim::lan::PlayerKey>,
    ) {
        let warden = self.warden_tracker_tag();
        let raid_omen = self
            .server
            .raiding
            .0
            .omen_loaded
            .then_some(self.server.raiding.0.omen_position);
        if warden.is_none() && raid_omen.is_none() {
            return;
        }
        if let Some(key) = owner_key {
            let mut records = crate::game::server_side::players::ServerPlayers::new(
                &mut self.server.players,
                &mut lp.common.pl,
                &mut lp.pl,
            );
            if let Some(progress) = records.progress_parts(key) {
                sunrise_sim::lan::playerdata::with_warden(progress.data, warden);
                if let Some(pos) = raid_omen {
                    sunrise_sim::lan::playerdata::with_raid_omen_position(progress.data, pos);
                }
                return;
            }
        }
        sunrise_sim::lan::playerdata::with_warden(&mut lp.pl.data, warden);
        if let Some(pos) = raid_omen {
            sunrise_sim::lan::playerdata::with_raid_omen_position(&mut lp.pl.data, pos);
        }
    }

    pub(in crate::game) fn save_placed_players(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) -> bool {
        let mut owner_saved = false;
        if self
            .common
            .options
            .execution_role
            .writes_singleplayer_player()
            && !self.server.crash_save.keep_owner_file
        {
            self.sync_owner_persistent_fields(lp);
            let stored_owner = self.store_owner(lp);

            if stored_owner.is_some()
                || (self.server.lan.is_none() && lp.common.pl.player.is_some())
            {
                if stored_owner.is_none() {
                    self.sync_level(lp);
                    self.save_warden_tracker();
                    self.save_raid_omen_position();
                }

                let _ = self.finish_player_autosaves(lp, true);
                match self.write_owner_player_with_root_vehicle_handoff() {
                    Ok(()) => {
                        owner_saved = true;
                        self.save_stats(lp);
                        self.save_advancements(lp);
                        if let Some((uuid, name)) = stored_owner
                            && let Some(directory) =
                                self.with_world_dir(sunrise_sim::lan::playerdata::directory)
                        {
                            self.native_player_save_to_file(lp, uuid, &name, &directory);
                        }
                    }
                    Err(error) => {
                        log::warn!("Sunrise: the owner's playerdata is not saved: {error}")
                    }
                }
            }
        }
        if self.common.options.execution_role.is_logical_server() {
            let mut saving = self.guests_to_autosave(lp);
            let encode_context = self.attachment_codec_context(lp);
            let game_time = self.common.level_data.game_time;
            let root = self.server.session.0.root().ok().cloned();
            let owner = if let (Some(host), Some(root)) = (self.server.lan.as_mut(), root) {
                let owner = host.owner.as_ref().map(|owner| owner.uuid);
                host.hub.guests.update_all(|g| {
                    if let Some(vehicle) = saving.remove(&g.uuid) {
                        let records = crate::game::server_side::players::ServerPlayersRef::new(
                            &self.server.players,
                            &lp.common.pl,
                            &lp.pl,
                        );
                        let progress = records
                            .progress_view(g.player)
                            .expect(crate::game::lan_crafting::NO_RECORD);
                        if std::env::var_os("SUNRISE_DEV_ADVANCEMENT_SELECTOR_AUDIT").is_some() {
                            eprintln!(
                                "advancement selector model raw: {}",
                                serde_json::json!({"conn":g.conn,"name":g.name,
                                    "uuid":sunrise_protocol::crypto::uuid_string(g.uuid),
                                    "game_time":game_time,
                                    "progress":progress.advancements.to_json(&self.common.adv.tree, sunrise_world::DATA_VERSION)})
                            );
                        }
                        let player = crate::game::server_side::lan_crafting::record_view(
                            &self.server.players,
                            lp,
                            g.player,
                        );
                        let body = records
                            .body_view(g.player)
                            .expect(crate::game::lan_crafting::NO_RECORD);
                        let mode = records
                            .mode_view(g.player)
                            .expect(crate::game::lan_crafting::NO_RECORD);
                        let Some(writer) = self.server.session.0.autosaves() else {
                            return;
                        };
                        let queued = root.with_dir(|world| {
                            writer.enqueue_with_vehicle(
                                g,
                                player,
                                body,
                                progress,
                                mode,
                                world,
                                self.common.res.items(),
                                encode_context.as_ref(),
                                vehicle,
                            )
                        });
                        if queued.is_err() {
                            log::warn!("Sunrise: {} is not saved: the world is closed", g.name);
                        }
                    }
                });
                Some(owner)
            } else {
                None
            };
            if let (Some(owner), Some(host)) = (owner, self.server.lan.as_ref()) {
                self.save_connected_guest_statistics(host);
                for guest in host.hub.guests.iter() {
                    if Some(guest.uuid) != owner
                        && self.server.players.contains_conn(host, guest.conn)
                    {
                        self.save_guest_advancements(host, guest);
                    }
                }
            }
        }

        let _ = self.finish_player_autosaves(lp, true);
        owner_saved
    }

    pub(in crate::game) fn save_world_metadata(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        owner_saved: bool,
    ) -> Result<()> {
        self.save_maps();
        self.save_random_sequences();
        self.save_fight(lp);
        self.save_wandering_trader();
        self.save_scoreboard();
        self.save_bossbars();
        self.save_schedule();
        self.save_warden_tracker();
        self.save_raid_omen_position();
        self.sync_world_level_data(lp);
        if self
            .common
            .options
            .execution_role
            .writes_singleplayer_player()
            && !owner_saved
        {
            let root = self.server.session.0.root()?;
            self.common.level.write_keeping_player_bound(root)?;
        } else {
            let root = self.server.session.0.root()?;
            self.common.level.write_without_player_bound(root)?;
        }
        if let Err(error) = self.save_world_state(lp) {
            log::warn!("autosave world state skipped: {error}");
        }
        Ok(())
    }
}
