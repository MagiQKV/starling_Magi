use super::level_format::{LevelEnvironments, LevelFormat, pack_environment, same_stacks};
pub(in crate::game) use super::opening::RemoteOpening;
use super::*;
use crate::game::client_side::{
    replica_facts::EndpointFact,
    replicas::{LivePose, ReplicaRegistry, TransitionRefused},
};
use mod_api::{__private::entity_types as vt, EntityId};
use sunrise_core::{LevelKey, geometry::Aabb};
use sunrise_level::environment::Environment;
use sunrise_protocol::packets::configuration::Transfer;
use sunrise_sim::{
    lan::{
        playerdata::uuid_ints,
        view_transition::{RoleBinding, ViewEpoch, ViewRole, ViewTransition},
    },
    store::{
        base::{DEFAULT_MAX_AIR, EntityBase, RemovalReason},
        cold::ColdBase,
        entity_store::EntityStore,
        key::EntityKey,
        level_lifetime::LevelLives,
        occupant::ClientOccupant,
    },
};

#[cfg(feature = "client")]
impl crate::game::ClientGame<'_> {
    pub(in crate::game::client_side) fn client_refresh_infiniburn(
        &mut self,
        lp: &mut crate::game::ClientTurn,
    ) {
        lp.common.lv.world.infiniburn =
            Some(self.resolve_level_infiniburn(self.dimension_type(lp)));
    }
    /// Close the transport before finishing any pack feedback, but keep the pack manager's
    /// prompt state until that feedback has been processed.
    pub(in crate::game::client_side) fn close_server_session(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        reason: Option<Text>,
        before_pack_cleanup: impl FnOnce(&mut crate::game::server_packs::ServerPackState),
    ) -> Result<()> {
        self.client_logging_out(lp);
        self.finish_leave_server_with(lp, reason, before_pack_cleanup)
    }

    /// Tear down the client's server session without firing `client_logging_out`:
    /// used after `client_logging_out` has already run (`leave_server`, integrated
    /// server close), and for aborted or failed `ConnectScreen` / login-handshake
    /// attempts that never reached `ClientCommonPacketListenerImpl` or
    /// `Minecraft.disconnect`.
    pub(in crate::game) fn finish_leave_server(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        reason: Option<Text>,
    ) -> Result<()> {
        self.finish_leave_server_with(lp, reason, |_| {})
    }

    fn finish_leave_server_with(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        reason: Option<Text>,
        before_pack_cleanup: impl FnOnce(&mut crate::game::server_packs::ServerPackState),
    ) -> Result<()> {
        self.finish_perf();
        // The last world's camera goes with the session: frames without a level extract none.
        self.client.native_camera_frame = None;
        // The one boundary every network session passes when it closes here: the player leaving,
        // or this client ending it with a reason (a raw disconnect closed it already, with the
        // connection's or the server's).
        match &reason {
            None => self.connection_left(sunrise_hooks::connection::Left::Disconnected),
            Some(reason) => self.connection_ended(
                &reason.plain(),
                reason.translation_key(),
                sunrise_hooks::connection::By::Client,
            ),
        }
        self.clear_waypoints();
        self.hud_disconnected();
        self.reset_server_debug_lines();
        // Vanilla's Hud also ticks on the title and connect screens, so the
        // action bar has run out by the next world; Sunrise's ticks in one.
        self.client.titles.overlay_time = 0;
        // GameRenderer.resetData and narrator.clear (Minecraft.disconnect).
        self.client.item_activation.reset();
        // Kept mod block entity geometry belongs to the world leaving.
        self.client.kept_block_entities.get_mut().clear();
        self.client.debug_density.borrow_mut().clear();
        self.client.mod_view_distances.take();
        self.clear_narrator();
        // A world is leaving either way: its icon attempt goes with it.
        self.client.world_icon = None;
        crate::game::client_side::deepseek::forget_world();
        // Minecraft.disconnect: the client level goes.
        if self.client.remote.is_some() {
            self.forget_all_remote_columns(lp);
        }
        if let Some(old) = self
            .client
            .remote
            .as_mut()
            .and_then(|r| r.heard_level.take())
        {
            self.notify_all_remote_entities_leave(lp, &old);
            self.native_client_level_unload(lp, &old);
        }
        self.client.packet_holds.borrow_mut().clear();
        self.client.native_client_commands.pending_commands.clear();
        self.client.native_client_commands.pending_chats.clear();
        self.client.respawn_attributes = Default::default();
        if let Some(mut r) = self.client.remote.take() {
            r.session.disconnect();
            self.clear_spectated_entity_post_effect();
            self.reset_creative_contents();
            self.refresh_creative_search_tags();
        }
        // Minecraft.disconnect -> updateLevelInEngines(null), after logout and level
        // unload: stop even the sounds a listener started during teardown.
        self.client.ambience.clear(&mut self.client.audio.0);
        self.client
            .music
            .stop_playing(None, &mut self.client.audio.0);
        self.client.audio.0.leave_level();
        self.client.jukebox_sounds.clear();
        self.client.mod_sounds.clear();
        self.clear_entity_sound_rows();
        self.update_window_title(lp);
        self.client.gui.atlas.clear_object_skins();
        before_pack_cleanup(&mut self.client.server_packs.0);
        self.server_packs_disconnect(lp);
        self.client.code_of_conduct = None;
        self.reset_tutorial();
        self.close_dialogs();
        // Gui.setScreen -> KeyMapping.releaseAll: the title or disconnect
        // screen releases every held key. Its release goes to that screen,
        // so a key kept here would still be down in the next world (#3246).
        self.clear_device_keys();
        self.set_mapping_held("key.attack", false);
        self.set_mapping_held("key.use", false);
        // The shared world is closing: its invite code ends with it.
        self.friends_lan_closed();
        // Minecraft.disconnect waits for the integrated server before showing the title.
        let had_integrated = self.client.integrated.is_some();
        let stop_result = self
            .client
            .integrated
            .take()
            .map(|server| server.stop())
            .transpose();
        // Keep the server's registry snapshot until the thread has joined, even on error.
        sunrise_gameplay_common::game::lan_common::sync::forget_sync_data();
        mod_api::content::crash::clear_detail("Server");
        self.common.clock = Default::default();
        self.common.ui.clocks = sunrise_gameplay_common::game::clocks::WorldClocks::new(
            sunrise_gameplay_common::game::clocks::ClockLayout::builtin(),
        );
        self.common.adv = Default::default();
        lp.common.pl.reset_advancements();
        lp.common.pl.stats = Default::default();
        self.common.score.replace_board(Default::default());
        self.common.server_items = None;
        self.common.recipe_tables.clear_session();
        self.reset_client_recipe_book(lp);
        self.refresh_recipe_property_context();
        self.common.world_biomes = None;
        self.common.world_biomes_base = None;
        self.client.streaming = MeshStreamer::new(Arc::new(NoTerrain), self.worker_context(), 1);
        self.client.streaming.paused = true;
        self.reset_client_world(lp, 0);
        self.remove_local_player_body(lp);
        self.client.post_effects.clear();
        self.clear_spectated_entity_post_effect();
        // Out of the server's bed: InBedChatScreen goes with the level.
        lp.common.pl.sleeping = None;
        lp.common.pl.sleep_timer = 0;
        self.client_clear_entities(lp);
        self.reset_replicas(lp, LevelKey::OVERWORLD.id());
        self.common.score.replace_board(Default::default());
        self.client.tab_list.0 = Default::default();
        lp.common.lv.border = Default::default();
        self.set_screen(lp, Screen::Playing);
        lp.common.pl.container = None;
        self.clear_lod();
        self.client.pending_uploads.0.clear();
        if let Some(r) = self.client.renderer.0.as_mut() {
            r.clear_sections(lp.common.lv.world.layout());
        }
        let saves = std::env::current_dir().unwrap_or_default().join("saves");
        let mut title = self
            .new_title(saves.clone())
            .with_user(|| self.common.options.player_name());
        title.last_server = self.client.settings.file.string("lastServer");
        title.skip_multiplayer_warning = self.client.settings.file.bool("skipMultiplayerWarning");
        if let Err(err) = stop_result {
            // Always restore the title screen before reporting an integrated-server stop failure.
            title.failed(err.to_string());
            self.show_title(lp, title);
            self.capture(lp, false);
            return Err(err);
        }
        if had_integrated && reason.is_none() {
            self.show_title(lp, title);
            self.capture(lp, false);
            return Ok(());
        }
        title.mode = sunrise_client::title::Mode::Multiplayer(match reason {
            Some(reason) => sunrise_client::multiplayer::Screen::Disconnected {
                reason,
                retry: None,
                lines: std::cell::Cell::new(1),
            },
            None => sunrise_client::multiplayer::Screen::list(&saves),
        });
        self.show_title(lp, title);
        self.offer_retry();
        self.capture(lp, false);
        Ok(())
    }
    pub fn connect_remote_session(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        address: &str,
        name: &str,
        local: Option<sunrise_protocol::connection::Pipe>,
        cookies: Option<sunrise_client_lib::net::Cookies>,
        lan: bool,
        realm: bool,
        list_name: Option<&str>,
    ) -> Result<()> {
        let opening =
            self.open_remote_session(address, name, local, cookies, lan, true, list_name)?;
        self.install_remote_session(lp, opening, lan, realm)
    }
    /// Switch to a (possibly new) dimension: a fresh client level.
    #[sunrise_mod_api_macros::replaceable]
    pub fn enter_remote_dimension(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        spawn: &play::SpawnInfo,
        entry: RemoteDimensionEntry,
        reason: sunrise_client_render::level_loading::Reason,
    ) {
        self.enter_remote_dimension_with_roles(lp, spawn, entry, reason, None);
    }

    /// `enter_remote_dimension`; `roles` is a respawn's view-role rebuild (its travel slot), run once the old level's Unload has returned.
    pub(in crate::game::client_side) fn enter_remote_dimension_with_roles(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        spawn: &play::SpawnInfo,
        entry: RemoteDimensionEntry,
        reason: sunrise_client_render::level_loading::Reason,
        mut roles: Option<Option<i32>>,
    ) {
        // The replacement player starts with its inventory menu, even if the
        // server switched levels without closing the previous container.
        self.remote_close_local(lp);
        lp.common.pl.carried = None;
        lp.common.pl.craft_grid.fill(None);
        self.set_screen(lp, Screen::Playing);
        let Some(r) = self.client.remote.as_mut() else {
            return;
        };
        r.craft_result = None;
        r.state_id = 0;
        // handleRespawn keeps the ClientLevel only for the same level key:
        // two levels sharing a dimension type are still two levels.
        let same = matches!(
            entry,
            RemoteDimensionEntry::Respawn | RemoteDimensionEntry::DeathRespawn
        ) && r.heard_level.as_deref() == Some(spawn.dimension.as_str());
        // An open LevelLoadingScreen keeps its presentation, even if it is vanilla.
        // New screens for login and death do not receive transition keys.
        let transition_from = if matches!(entry, RemoteDimensionEntry::Respawn)
            && !r.level_load.is_active()
            && r.heard_level.is_some()
        {
            Some(r.level_key)
        } else {
            None
        };
        let adjust_mode = if matches!(
            entry,
            RemoteDimensionEntry::Respawn | RemoteDimensionEntry::DeathRespawn
        ) {
            lp.common.pl.mode
        } else {
            sunrise_command::args::GameMode::Survival
        };
        let mode = sunrise_gameplay_common::game_modes::mode_from_id(spawn.game_type);
        let previous = spawn
            .previous_game_type
            .map(sunrise_gameplay_common::game_modes::mode_from_id);
        let body_flight = lp
            .common
            .pl
            .player
            .as_ref()
            .map(|p| (p.flying, p.flying_speed));
        let r = self.client.remote.as_mut().unwrap();
        let new_logical_player =
            !matches!(entry, RemoteDimensionEntry::Login) || !r.has_logical_player;
        // A Sunrise server's bulk edit sends whole columns with the light
        // from before its relight; any other server's packet light is final.
        let relight_resent = r.quiet_commands;
        let format: LevelFormat = r.level_format(spawn);
        let level_key = mod_api::__private::dimension_key(&spawn.dimension);
        let replacement = if same {
            self.apply_respawn_roles(lp, &spawn.dimension, roles.take());
            None
        } else {
            // ClientLevel's constructor posts Load before Minecraft.setLevel unloads
            // the old level. Give the new level its own handle without retiring the
            // old one, which must still read its existing chunks during Unload.
            let epoch = sunrise_gameplay_common::game::native_lifecycle_common::fresh_epoch();
            let handle = mod_api::LevelRef::new(epoch, level_key);
            let mut world =
                sunrise_gameplay_common::game::native_hooks::block_entity_on_load::world_for_mods(
                    self.common.res.facts().air,
                    spawn.seed,
                );
            world.shape = format.shape;
            r.constructing_level = Some(ConstructingClientLevel {
                handle,
                world,
                facts: format.facts.clone(),
            });
            self.native_client_level_load(lp, &spawn.dimension);
            let level = self
                .client
                .remote
                .as_mut()
                .unwrap()
                .constructing_level
                .take()
                .unwrap();
            self.abort_abandoned_transactions(lp, 0);
            self.unload_client_level(lp);
            self.apply_respawn_roles(lp, &spawn.dimension, roles.take());
            self.forget_all_remote_columns(lp);
            Some(level)
        };
        // Keep the retiring level's metadata in place until its Unload has returned.
        self.track_remote_levels(&spawn.dimension);
        let r = self.client.remote.as_mut().unwrap();
        if !same {
            r.collider_shove_start = None;
            // A same-level respawn keeps the existing ClientLevel's seed and sea level.
            r.hashed_seed = spawn.seed;
            r.sea_level = spawn.sea_level;
        }
        let dimension = format.dimension;
        r.chunk_format = format.chunk_format;
        r.level_facts = format.facts;
        r.synced_type = format.synced_type;
        r.dimension = dimension;
        r.resolve_clocks();
        let sync_now = replacement.is_none();
        r.level = spawn.dimension.clone();
        r.level_key = level_key;
        if new_logical_player {
            self.client.drop_spam_throttler = Default::default();
            lp.common.pl.abilities = sunrise_sim::lan::abilities::PlayerAbilities::default();
            r.own_player_info = std::cell::OnceCell::new();
            // The new LocalPlayer, admitted now, counts its ticks from 0.
            r.own_tick_count = 0;
        } else if let Some((flying, flying_speed)) = body_flight {
            r.sync_body_flight(lp, flying, flying_speed);
        }
        r.has_logical_player = true;
        // handleLogin/handleRespawn run adjustPlayer(newPlayer) before setLocalMode.
        lp.common.pl.abilities.update_for_mode(adjust_mode.id());
        r.flat = spawn.flat;
        r.loaded_sent = false;
        // A replacement LevelLoadingScreen starts its bar from nothing (the
        // first one carries on from the server's start).
        if lp.common.pl.player.is_some() {
            self.client.loading_progress = 0.0;
        }
        // startWaitingForNewLevel: `LevelLoadTracker.startClientLoad` and the
        // `LevelLoadingScreen`.
        let transition_factory = transition_from.and_then(|from| {
            sunrise_client_render::dimension_transition::select(r.level_key, from)
        });
        r.level_load.start_client_load(client_millis(), reason);
        // A replacement LocalPlayer has a fresh ambient mood and sendPosition baseline.
        self.client.ambience.moodiness = 0.0;
        r.position_sender = Default::default();
        r.predictions.clear();
        r.abandoned_uses.clear();
        self.set_local_mode_with_previous(lp, mode, previous);
        debug_assert!(!same || lp.common.lv.dim() == Dim::named(&spawn.dimension));
        self.build_level_environments();
        self.sync_timeline_registries();
        if sync_now {
            self.sync_remote_clocks(lp);
        }
        // ClientPacketListener.handleLogin / handleRespawn: the server's
        // Player.getLastDeathLocation, for the recovery compass.
        self.common.level.last_death = spawn
            .last_death
            .as_ref()
            .map(|d| (d.dimension.clone(), d.pos));
        if let Some(level) = replacement {
            self.common.clock.reset_client_level_tick_state();
            let mut streaming = MeshStreamer::new(
                Arc::new(NoTerrain),
                self.worker_context(),
                self.common.res.threads(),
            );
            streaming.remote = true;
            streaming.radius = self.client.streaming.radius;
            // SpawnInfo already carries the hashed seed the client's BiomeManager holds.
            streaming.biome_zoom = sunrise_core::biome::BiomeZoom::new(spawn.seed);
            self.client.streaming = streaming;
            lp.common.lv.bodies.clear();
            self.clear_remote_objects(lp);
            self.clear_remote_projectiles(lp);
            self.install_client_world(lp, level.world, Dim::named(&spawn.dimension));
            self.sync_remote_clocks(lp);
            if let Some(remote) = self.client.remote.as_ref() {
                lp.common
                    .lv
                    .world
                    .chunks
                    .track_connection_groups(remote.group_count.clone());
            }
            // The border and weather belong to this ClientLevel, not the connection.
            lp.common.lv.border = Default::default();
            self.common.level_data.weather = Default::default();
            // A same-level respawn keeps the level; a replacement retires the
            // old handles and adopts the epoch already given to Load listeners.
            self.native_lifecycle_open_at(lp, level.handle.epoch());
            self.native_lifecycle_world_ready(lp);
            self.clear_client_level_particles();
            if let Some(r) = self.client.remote.as_mut() {
                debug_assert!(r.heard_level.is_none());
                r.heard_level = Some(spawn.dimension.clone());
                r.synced_attributes.clear();
                r.general.clear();
                r.colliders.clear();
                r.glowing.clear();
                // The entity ids are the old world's; the new dimension's
                // player entities re-map to their profiles on AddEntity.
                r.level_players.clear();
                r.level_uuids.clear();
                r.level_entity_uuids.clear();
                r.level_player_infos.clear();
                r.level_player_names.clear();
                r.level_player_textures.clear();
                // A new ClientLevel: a new chunk storage, centred on 0, 0.
                r.chunk_center = (0, 0);
                r.awaiting_viewed_chunk_center = false;
            }
            self.clear_lod();
            self.client.pending_uploads.0.clear();
            if let Some(renderer) = self.client.renderer.0.as_mut() {
                renderer.clear_sections(lp.common.lv.world.layout());
            }
            // Minecraft.setLevel -> updateLevelInEngines, after the old-level unload.
            self.stop_sounds_for_new_level();
        }
        self.client.audio.0.set_world(&spawn.dimension);
        self.client.streaming.relight_resent = relight_resent;
        let has_sky = self
            .client
            .remote
            .as_ref()
            .is_none_or(|r| r.dimension.has_skylight);
        self.client.streaming.sky_light = has_sky;
        self.client.streaming.nether_shading = self.nether_lighting(lp);
        let player = lp.common.pl.player.as_ref();
        self.client
            .particles
            .0
            .detach_tracking_target(TrackingTarget::LocalPlayer, || {
                player.map(player_tracking_body)
            });
        if new_logical_player {
            self.drop_remote_player(lp);
        } else {
            self.retain_remote_player_on_login(lp);
        }
        // ClientLevel.addEntity admits the local player before the position packet.
        self.admit_local_replica(
            lp,
            &spawn.dimension,
            matches!(entry, RemoteDimensionEntry::Login),
            same,
        );
        // handleLogin / handleRespawn: the new player exists before any position packet.
        self.client_publish_local_player();
        // handleLogin / handleRespawn: LocalPlayer.setPortalCooldown, so a
        // player who arrives standing in a portal gets no overlay from it.
        lp.common.pl.portal_player.cooldown = spawn.portal_cooldown;
        if let Some(profile) = self.client.remote.as_ref().map(|remote| remote.profile) {
            self.initialize_entity(lp, Holder::Player(profile), "minecraft:player");
        }
        self.finish_remote_level(lp);
        if let Some(registration) = transition_factory
            && registration.factory_owner.is_enabled()
            && let Ok(presentation) = registration.factory_owner.call(
                "dimension transition screen",
                "dimension_transition_screen_factory",
                || {
                    sunrise_client_render::dimension_transition::ActiveTransitionScreen::new(
                        registration.draw_owner.clone(),
                        registration.factory.create(
                            &crate::game::client_side::ClientAt {
                                g: &mut *self,
                                lp: &mut *lp,
                            },
                            reason.into(),
                        ),
                    )
                },
            )
            && let Some(r) = self.client.remote.as_mut()
        {
            r.level_load.set_transition_screen(presentation);
        }
    }
    pub(in crate::game::client_side) fn finish_remote_level(
        &mut self,
        lp: &mut crate::game::ClientTurn,
    ) {
        self.client_refresh_infiniburn(lp);
        self.apply_settings(lp);
    }
    /// Binds a fresh active registry, store and facts to `level`; the serial counter and epoch source are kept.
    pub(in crate::game) fn reset_replicas(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        level: &str,
    ) {
        let level = LevelKey::parse(level).unwrap_or_else(|err| {
            log::warn!("Sunrise: replicas bind to the overworld: {err}");
            LevelKey::OVERWORLD
        });
        self.client.replicas.clear_player_records();
        self.client.replicas = ReplicaRegistry::new(RoleBinding {
            role: ViewRole::Active,
            epoch: ViewEpoch::FIRST,
            level,
        });
        self.clear_replica_state(lp, level);
    }

    /// Replaces the replica store (and its riding graph), endpoint facts and bodies; the registry and serials stay as they are.
    fn clear_replica_state(&mut self, lp: &mut crate::game::ClientTurn, level: LevelKey) {
        self.client.replica_store = EntityStore::new(LevelLives::default().open(level));
        self.client.endpoint_facts.clear();
        self.client.display_render.0 = Default::default();
        lp.common.lv.bodies.clear();
    }

    /// Applies a server view transition; the rows of a retired active role go, any other viewed world stays.
    pub(in crate::game) fn apply_view_transition(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        transition: &ViewTransition,
    ) -> std::result::Result<bool, TransitionRefused> {
        let retired = self.client.replicas.apply(transition)?;
        if retired {
            let level = self.client.replicas.binding().level;
            self.clear_replica_state(lp, level);
        }
        Ok(retired)
    }

    /// Admits the local player's endpoint: a login rebinds every registry, a cross-level respawn retires the others, a same-level respawn keeps them.
    fn admit_local_replica(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        level: &str,
        login: bool,
        same_level: bool,
    ) {
        let Some((wire, profile)) = self
            .client
            .remote
            .as_ref()
            .map(|r| (EntityId::from_wire(r.entity_id), r.profile))
        else {
            return;
        };
        let Some(wire) = wire else {
            log::warn!("Sunrise: the local player has no replica: invalid entity id");
            return;
        };
        if login {
            self.reset_replicas(lp, level);
        } else {
            if !same_level {
                let local = self.client.replicas.local_id().map(|local| local.wire);
                let others: Vec<EntityId> = self
                    .client
                    .replicas
                    .iter_wire()
                    .map(|(other, ..)| other)
                    .filter(|&other| Some(other) != local)
                    .collect();
                for other in others {
                    self.client.replicas.retire_local(
                        &mut self.client.replica_store,
                        &mut self.client.endpoint_facts,
                        other,
                        RemovalReason::ChangedDimension,
                    );
                }
                lp.common.lv.bodies.clear();
            }
            if let Some((old, _)) = self.client.replicas.local() {
                self.client.endpoint_facts.remove(old);
                let mut edit = self.client.replica_store.edit();
                edit.stop_riding(ClientOccupant(old));
                edit.eject_passengers(ClientOccupant(old));
                edit.remove(old, RemovalReason::ChangedDimension);
            }
        }
        self.bind_local_replica(wire, profile, login);
    }

    /// `ClientLevel.addEntity` of the local player: its replica under `wire`, bound as the local endpoint; `login` starts the early-attribute carry.
    pub(in crate::game) fn bind_local_replica(
        &mut self,
        wire: EntityId,
        profile: u128,
        login: bool,
    ) -> Option<EntityKey> {
        self.client
            .replicas
            .ensure_player_record(&mut self.client.replica_serials, profile);
        let base = EntityBase::new(
            wire,
            vt::PLAYER,
            uuid_ints(profile),
            Vec3::ZERO,
            DEFAULT_MAX_AIR,
        );
        let bounds = Aabb::new(Vec3::ZERO, Vec3::ZERO);
        let key = match self
            .client
            .replica_store
            .edit()
            .spawn(base, ColdBase::new(), bounds, true)
        {
            Ok(key) => key,
            Err(clash) => {
                log::warn!("Sunrise: the local player has no replica: {clash:?}");
                return None;
            }
        };
        let (replica, _) = if login {
            self.client
                .replicas
                .login_endpoint(&mut self.client.replica_serials, wire, key)
        } else {
            self.client
                .replicas
                .respawn_local(&mut self.client.replica_serials, wire, key)
        };
        self.client
            .replicas
            .set_live_pose(key, LivePose::new(Vec3::ZERO, 0.0, 0.0));
        self.client.endpoint_facts.insert(
            replica,
            key,
            EndpointFact {
                is_player: true,
                ..EndpointFact::new(vt::PLAYER)
            },
        );
        Some(key)
    }
    /// A joined client's trust keys, fetched off the game thread. Minecraft makes its
    /// services once per run; a new set ends the skin verdicts made with the old one.
    fn fresh_services_keys(&mut self) -> Arc<std::sync::Mutex<ServicesKeys>> {
        self.client.skin_downloads.0.borrow_mut().forget_unpacked();
        ServicesKeys::fetching()
    }
    /// Prepare an offline client session and remote state for packet-driven tests.
    /// A replayed or viewed world checks its players' signed properties as a joined
    /// client does.
    pub fn init_remote_for_replay(&mut self, lp: &mut crate::game::ClientTurn) -> Result<()> {
        // Resolve fallible resources before mutating state or clearing the title screen.
        let root = self.common.options.resources.clone();
        let builtin = builtin_registries(&root).ok_or("Resources are incomplete")?;
        let professions = self.client_professions()?;
        // Minecraft builds its `Services` once per client: a replay that opens a new
        // session on every seek keeps the keys the session it replaces is fetching or
        // has fetched.
        let services_keys = match &self.client.remote {
            Some(remote) => remote.services_keys.clone(),
            None => self.fresh_services_keys(),
        };
        self.reset_client_item_use(lp);
        self.client.realm_session = false;
        self.client.lan_session = false;
        self.reset_tutorial();
        self.client.perf.world_opening();
        self.common.world_biomes = None;
        self.common.world_biomes_base = None;
        let lang = Arc::new(sunrise_sim::lang_load::load_language(&root));
        let info = self
            .client
            .settings
            .client_information(client_view_distance(self.client.settings.render_distance));
        let auth = self.auth();
        let name = auth.as_ref().map_or("ReplayPlayer", |a| a.name.as_str());
        let user = auth.as_ref().map_or_else(
            || {
                (
                    name.to_owned(),
                    sunrise_protocol::crypto::offline_uuid(name),
                )
            },
            |a| (a.name.clone(), a.uuid),
        );
        self.server_packs_connect(None, None, user);
        let session = Session::replay(name);
        let player_type = super::super::perspective::player_type(&root);
        let mut streaming = MeshStreamer::new(
            Arc::new(NoTerrain),
            self.worker_context(),
            self.common.res.threads(),
        );
        streaming.remote = true;
        streaming.radius = self.client.settings.render_distance;
        self.client.streaming = streaming;
        self.abort_abandoned_transactions(lp, 0);
        self.reset_replicas(lp, LevelKey::OVERWORLD.id());
        self.clear_remote_objects(lp);
        self.clear_remote_projectiles(lp);
        self.clear_client_level_particles();
        self.client.remote = None;
        self.common.ui.clocks = sunrise_gameplay_common::game::clocks::WorldClocks::new(
            sunrise_gameplay_common::game::clocks::ClockLayout::builtin(),
        );
        self.reset_client_world_in(lp, 0, Dim::Overworld);
        let group_count = sunrise_level::chunk_map::ConnectionGroupCount::default();
        lp.common
            .lv
            .world
            .chunks
            .track_connection_groups(group_count.clone());
        lp.common.pl.inventory = vec![None; 36];
        lp.common.pl.offhand = None;
        lp.common.pl.armor = [None, None, None, None];
        lp.common.pl.equipment = Default::default();
        lp.common.pl.craft_grid = vec![None; 9];
        lp.common.pl.craft_size = 2;
        self.remove_local_player_body(lp);
        lp.common.pl.spawn = None;
        self.common.level.world_spawn_dimension = None;
        self.set_client_mining(lp, None);
        lp.common.pl.container = None;
        lp.common.pl.carried = None;
        lp.common.pl.using = None;

        lp.common.pl.experience = Experience {
            level: 0,
            progress: 0.0,
            total: 0,
        };
        self.common.ui.registries = Default::default();
        self.build_registries();
        self.common.ui.registries.permission = 0;
        self.client.chat_ui.chat.clear();
        self.set_screen(lp, Screen::Playing);
        self.client.title.0 = None;
        self.clear_lod();
        self.client.pending_uploads.0.clear();
        if let Some(r) = self.client.renderer.0.as_mut() {
            r.clear_sections(lp.common.lv.world.layout());
        }
        self.apply_settings(lp);
        self.clear_waypoints();
        self.client.boss_overlay.reset();

        self.client.native_client_commands.pending_commands.clear();
        self.client.native_client_commands.pending_chats.clear();
        let chat_tree = self.chat_tree_for(lp, None);

        self.common.ui.registries.selector_tokens.clear();
        self.client.respawn_attributes = Default::default();
        self.client.remote = Some(self.build_remote(RemoteInit {
            session,
            professions,
            brand: "sunrise-offline".into(),
            builtin,
            status: "Offline packet session".into(),
            lang,
            logged_in: true,
            sent_info: info,
            group_count,
            services_keys,
            chat_tree,
            player_type,
        }));
        self.set_local_mode_with_previous(lp, sunrise_command::args::GameMode::Survival, None);
        self.common.clock = sunrise_sim::clock::FixedStep::client();
        self.common.adv = Default::default();
        lp.common.pl.reset_advancements();
        lp.common.pl.stats = Default::default();
        Ok(())
    }
    pub(in crate::game::client_side) fn install_remote_session(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        opening: RemoteOpening,
        lan: bool,
        realm: bool,
    ) -> Result<()> {
        // Resolve fallible resources before mutating state or hiding the title screen.
        let professions = self.client_professions()?;
        let RemoteOpening {
            session,
            builtin,
            lang,
            info,
            user,
            local,
            list_name,
        } = opening;
        self.reset_client_item_use(lp);
        self.client.realm_session = realm;
        self.client.lan_session = lan;
        self.reset_tutorial();
        self.client.perf.world_opening();
        if !local {
            // A server's own biomes come over the connection, not from the last local world.
            self.common.world_biomes = None;
            self.common.world_biomes_base = None;
            mod_api::content::crash::set_detail(
                "Server",
                sunrise_client_lib::net::shown_address(&session.address),
            );
        }
        self.server_packs_connect(
            (!local).then_some(&session.address),
            list_name.as_deref(),
            user,
        );
        let root = self.common.options.resources.clone();
        let player_type = super::super::perspective::player_type(&root);
        let mut streaming = MeshStreamer::new(
            Arc::new(NoTerrain),
            self.worker_context(),
            self.common.res.threads(),
        );
        streaming.remote = true;
        streaming.radius = self.client.settings.render_distance;
        self.client.streaming = streaming;
        self.abort_abandoned_transactions(lp, 0);
        self.reset_replicas(lp, LevelKey::OVERWORLD.id());
        self.clear_remote_objects(lp);
        self.clear_remote_projectiles(lp);
        self.clear_client_level_particles();
        self.client.remote = None;
        self.common.ui.clocks = sunrise_gameplay_common::game::clocks::WorldClocks::new(
            sunrise_gameplay_common::game::clocks::ClockLayout::builtin(),
        );
        self.reset_client_world_in(lp, 0, Dim::Overworld);
        let group_count = sunrise_level::chunk_map::ConnectionGroupCount::default();
        lp.common
            .lv
            .world
            .chunks
            .track_connection_groups(group_count.clone());
        lp.common.pl.inventory = vec![None; 36];
        lp.common.pl.offhand = None;
        lp.common.pl.armor = [None, None, None, None];
        lp.common.pl.equipment = Default::default();
        lp.common.pl.craft_grid = vec![None; 9];
        lp.common.pl.craft_size = 2;
        self.remove_local_player_body(lp);
        lp.common.pl.spawn = None;
        self.common.level.world_spawn_dimension = None;
        self.set_client_mining(lp, None);
        lp.common.pl.container = None;
        lp.common.pl.carried = None;
        lp.common.pl.using = None;
        self.client.clicks.miss_time = 0;
        // A new LocalPlayer has no effects: the server sends what it has
        // (ClientboundUpdateMobEffectPacket on placement).
        self.common.potions = Default::default();
        lp.common.pl.reset_potions();
        lp.common.pl.experience = Experience {
            level: 0,
            progress: 0.0,
            total: 0,
        };
        // The connected client never opens a server world (single player also
        // joins here), so load the registries its argument parsers and local
        // suggestions need before receiving the server's command tree.
        self.common.ui.registries = Default::default();
        self.build_registries();
        self.common.ui.registries.permission = 0;
        self.client.chat_ui.chat.clear();
        self.set_screen(lp, Screen::Playing);
        self.hide_title(lp);
        self.clear_lod();
        self.client.pending_uploads.0.clear();
        if let Some(r) = self.client.renderer.0.as_mut() {
            r.clear_sections(lp.common.lv.world.layout());
        }
        self.apply_settings(lp);
        self.clear_waypoints();
        self.client.boss_overlay.reset();
        // The chat's tree until the server sends its own, or forever when it
        // sends none: the game's own, plus the commands native mods own.
        self.client.native_client_commands.pending_commands.clear();
        self.client.native_client_commands.pending_chats.clear();
        let chat_tree = self.chat_tree_for(lp, None);
        let services_keys = self.fresh_services_keys();
        self.common.ui.registries.selector_tokens.clear();
        let status = lang
            .get("connect.connecting")
            .cloned()
            .unwrap_or_else(|| "Connecting to the server...".into());
        self.client.respawn_attributes = Default::default();
        self.client.remote = Some(self.build_remote(RemoteInit {
            session,
            professions,
            brand: "unknown".into(),
            builtin,
            status,
            lang,
            logged_in: false,
            sent_info: info,
            group_count,
            services_keys,
            chat_tree,
            player_type,
        }));
        self.set_local_mode_with_previous(lp, sunrise_command::args::GameMode::Survival, None);
        // The level's TickRateManager follows the server's ticking packets.
        self.common.clock = sunrise_sim::clock::FixedStep::client();
        // The player's advancements and statistics are the server's.
        self.common.adv = Default::default();
        lp.common.pl.reset_advancements();
        lp.common.pl.stats = Default::default();
        Ok(())
    }
    pub(in crate::game::client_side) fn install_remote_transfer(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        opening: RemoteOpening,
    ) -> Result<()> {
        self.connection_left(sunrise_hooks::connection::Left::Transferred);
        self.leave_server(lp, None)?;
        self.connection_starts(&opening.session.address, &opening.session.name, false);
        self.install_remote_session(lp, opening, false, false)
    }
    /// Disconnect and return to the multiplayer screen (DisconnectedScreen).
    pub fn leave_server(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        reason: Option<Text>,
    ) -> Result<()> {
        if reason.is_none()
            && self
                .client
                .integrated
                .as_ref()
                .is_some_and(|s| !s.stopped())
        {
            return self.begin_closing_save(lp, false);
        }
        self.close_server_session(lp, reason, |_| {})
    }
    pub(in crate::game::client_side) fn open_remote_session(
        &mut self,
        address: &str,
        name: &str,
        local: Option<sunrise_protocol::connection::Pipe>,
        cookies: Option<sunrise_client_lib::net::Cookies>,
        lan: bool,
        announce: bool,
        list_name: Option<&str>,
    ) -> Result<RemoteOpening> {
        let root = &self.common.options.resources;
        let item_data = Arc::clone(&self.common.res.core.item_data);
        let builtin = builtin_registries(root).ok_or("Resources are incomplete: registries.json is missing or invalid. Click \"Prepare again\" in the launcher (or run sunrise-prepare), then try again.")?;
        let lang = Arc::new(sunrise_sim::lang_load::load_language(root));
        let info = self
            .client
            .settings
            .client_information(client_view_distance(self.client.settings.render_distance));
        // A signed-in account always plays under its own name on servers (an online-mode one
        // takes no other). Starling: single player's own server, the name its world opened with
        // (a name chosen in Skin Customization goes first).
        let auth = self.auth();
        let name = match (&auth, &local) {
            (Some(a), None) => a.name.as_str(),
            _ => name,
        };
        let user = (
            name.to_owned(),
            auth.as_ref()
                .map_or_else(|| sunrise_protocol::crypto::offline_uuid(name), |a| a.uuid),
        );
        let is_local = local.is_some();
        if announce && !is_local {
            self.connection_starts(address, name, lan);
        }
        let inventory = sunrise_client_lib::net::LocalInventory::installed()
            .with_block_state_count(self.common.pack.assets.registry.len());
        let session = match (local, cookies) {
            (Some(pipe), _) => Session::connect_local(
                pipe,
                name,
                auth.clone(),
                info.clone(),
                lang.clone(),
                item_data,
                Arc::clone(&self.client.client_reports.0),
                inventory,
            ),
            (None, Some(cookies)) => Session::connect_transferred(
                address,
                name,
                auth.clone(),
                info.clone(),
                lang.clone(),
                cookies,
                item_data,
                Arc::clone(&self.client.client_reports.0),
                inventory,
            ),
            (None, None) => {
                let connect = if lan {
                    Session::connect_lan
                } else {
                    Session::connect
                };
                connect(
                    address,
                    name,
                    auth.clone(),
                    info.clone(),
                    lang.clone(),
                    item_data,
                    Arc::clone(&self.client.client_reports.0),
                    inventory,
                )
            }
        };
        Ok(RemoteOpening {
            session,
            builtin,
            lang,
            info,
            user,
            local: is_local,
            list_name: list_name.map(str::to_owned),
        })
    }
    /// Refuse invalid server data with the normal connection-error screen.
    pub(in crate::game) fn refuse_remote_input(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        error: impl std::fmt::Display,
    ) -> Result<()> {
        log::warn!("Sunrise: {error}");
        self.leave_server(
            lp,
            Some(Text::translate(
                "disconnect.genericReason",
                &[Text::literal(error.to_string())],
            )),
        )
    }
    /// `ClientPacketListener.handleLogin` when `Minecraft.player != null`: retain the live player, run `resetPos`, rebind residency, and reset input.
    pub(in crate::game::client_side) fn retain_remote_player_on_login(
        &mut self,
        lp: &mut crate::game::ClientTurn,
    ) {
        self.side_reset_client_item_use(lp);
        self.discard_own_hook(lp);
        if let Some(r) = self.client.remote.as_mut() {
            r.respawn_velocity = None;
        }
        let retained_max_health = lp.common.pl.player.as_mut().map(|player| {
            let _ = player.set_pose(sunrise_sim::pose::Pose::Standing);
            player.velocity = Vec3::ZERO;
            player.pitch = 0.0;
            let max_health = player
                .attribute("minecraft:max_health")
                .ok()
                .map(|v| v as f32);
            if let Some(max) = max_health {
                let _ = player.set_health(max, false);
            }
            max_health
        });
        if let Some(max_health) = retained_max_health {
            lp.common.pl.pitch = 0.0;
            if let Some(max) = max_health
                && let Some(r) = self.client.remote.as_mut()
            {
                r.health.0 = max;
            }
            self.client.chat_ui.death_time = 0;
        }
    }
    /// `handleTransfer`: close the old connection and start the new one now.
    /// Keep the old listener installed for the remaining handlers of this bundle.
    pub(in crate::game::client_side) fn start_remote_transfer(
        &mut self,
        transfer: Transfer,
    ) -> Result<Option<RemoteOpening>> {
        let Some(remote) = self.client.remote.as_ref() else {
            return Ok(None);
        };
        remote.session.close_after_pending();
        if remote.session.address == "local" {
            return Ok(None);
        }
        let address = format!("{}:{}", transfer.host, transfer.port);
        let name = remote.session.name.clone();
        let cookies = remote.session.cookies.clone();
        self.open_remote_session(&address, &name, None, Some(cookies), false, false, None)
            .map(Some)
    }
    /// The environment attributes of the level the player is in, from its synchronized dimension
    /// type, as `EnvironmentAttributeSystem.addDimensionLayer` takes `level.dimensionType()`'s
    /// attributes (and `addDynamicLayers` its timelines): the type's attributes and timelines over
    /// the client's own environment of that type, for gameplay, and over the packs' Polytone stack
    /// of that type, whose modifiers then apply over them, for the frame. A built-in level is
    /// included, so a data pack's Overworld reaches the frame; the base is the client's
    /// environment of the same type, so the Nether and the End keep their own file's layers (no
    /// weather) instead of the Overworld's. Only the three vanilla type IDs have a pack stack: a
    /// mod's type is drawn without the packs' layers. Run again when the packs change.
    ///
    /// Building one reads every biome file, so both are kept by type name with the JSON and the
    /// packs' stacks they were built from (`LevelEnvironments`): entering a level of an unchanged
    /// type again (a respawn, a travel back) reuses them as kept, without cloning the JSON, and a
    /// pack reload, which makes new stacks, builds only the frame's again, in the same entry.
    pub(in crate::game) fn build_level_environments(&mut self) {
        let stacks = self.client.client_pack.environments.as_ref();
        let Some(r) = self.client.remote.as_mut() else {
            return;
        };
        let Some((name, json)) = &r.synced_type else {
            r.level_environment = None;
            r.level_pack_environment = None;
            return;
        };
        if r.level_environments
            .get(name)
            .is_some_and(|e| e.json == *json)
        {
            let stale = r
                .level_environments
                .get(name)
                .is_some_and(|e| !same_stacks(e.stacks.as_ref(), stacks));
            let rebuilt =
                stale.then(|| pack_environment(name, json, stacks, &r.synced_timelines()));
            if let Some(e) = r.level_environments.get_mut(name) {
                if let Some(pack) = rebuilt {
                    e.pack = pack;
                    e.stacks = stacks.map(Arc::downgrade);
                }
                r.level_environment = e.own.clone();
                r.level_pack_environment = e.pack.clone();
            }
            return;
        }
        let timelines = r.synced_timelines();
        let own = Environment::with_type(self.common.res.environment_of(name), json, &timelines)
            .map(Arc::new);
        let pack = pack_environment(name, json, stacks, &timelines);
        r.level_environments.insert(
            name.clone(),
            LevelEnvironments {
                json: json.clone(),
                own: own.clone(),
                stacks: stacks.map(Arc::downgrade),
                pack: pack.clone(),
            },
        );
        r.level_environment = own;
        r.level_pack_environment = pack;
    }

    fn build_remote(&self, init: RemoteInit) -> Remote {
        Remote {
            selector_metadata_supported: true,
            professions: init.professions,
            display_address: Remote::display_address_for(&init.session.address),
            session: init.session,
            brand: init.brand,
            datapack_vanilla_values: None,
            particle_packet_random: sunrise_level::random_source::create(),
            recipe_viewer: Default::default(),
            features: ["minecraft:vanilla".to_string()].into(),
            quiet_commands: false,
            custom_books: false,
            logged_out: false,
            attachments: HashMap::new(),
            colliders: HashMap::new(),
            collider_shove_start: None,
            carry_age: Default::default(),
            // Starling: the server's far terrain offer (`lod_net`), once it makes one.
            far_terrain: None,
            builtin: init.builtin,
            status: init.status,
            lang: init.lang,
            registries: Arc::new(Dynamic::default()),
            tag_generation: None,
            configured_tags_published: false,
            fire_damage: None,
            variants: Arc::new(sunrise_sim::mobs::variants::VariantTables::default()),
            tags: None,
            enchantments: None,
            joined: false,
            reconfiguring: None,
            logged_in: init.logged_in,
            has_logical_player: false,
            local_entity_silent: false,
            entity_id: 0,
            camera: None,
            detached_camera: None,
            dimension: DimensionType::vanilla("minecraft:overworld"),
            level: "minecraft:overworld".into(),
            level_key: mod_api::DimensionKey::OVERWORLD,
            level_facts: None,
            level_environment: None,
            level_pack_environment: None,
            synced_type: None,
            level_environments: Default::default(),
            facts_cache: Default::default(),
            added_levels: Default::default(),
            viewed: Default::default(),
            // Starling: the level's hashed seed, from its login or respawn.
            hashed_seed: 0,
            sea_level: 63,
            chunk_format: Arc::new(ChunkFormat::new(
                &DimensionType::vanilla("minecraft:overworld"),
                Vec::new(),
                7,
            )),
            decoder: ChunkDecoder::new(),
            view_distance: self.client.settings.render_distance,
            simulation_distance: self.client.settings.simulation_distance,
            sequence: 0,
            last_teleport_sequence: -1,
            position_sender: Default::default(),
            last_input: 0,
            was_sprinting: false,
            was_shared_flags: 0,
            was_living_flags: 0,
            last_recorded_pose: None,
            carried: std::cell::Cell::new(None),
            respawn_velocity: None,
            loaded_sent: false,
            heard_level: None,
            datapacks: Default::default(),
            custom_registries: Default::default(),
            client_data_maps: Default::default(),
            client_data_maps_received: false,
            biome_keys: None,
            client_base_transformers: None,
            client_effective_transformers: None,
            constructing_level: None,
            level_load: sunrise_client_render::level_loading::LevelLoadTracker::new(0),
            sent_info: init.sent_info,
            group_count: init.group_count,
            predictions: HashMap::new(),
            use_prediction: None,
            abandoned_uses: Vec::new(),
            menu: ClientMenu::default(),
            ticked_before_player: std::collections::HashSet::new(),
            craft_result: None,
            menu_title: None,
            menu_title_snapshot: None,
            state_id: 0,
            inventory_state_id: 0,
            inventory_carried: None,
            inventory_craft_grid: Default::default(),
            inventory_craft_result: None,
            use_target: None,
            cauldron_entries: None,
            cauldron_receipt: 0,
            pending_cauldrons: Default::default(),
            menu_extra: None,
            tick_fluids: Vec::new(),
            tick_rain: Vec::new(),
            tick_standings: Vec::new(),
            tick_water_fx: Vec::new(),
            general: Default::default(),
            own_tick_count: 0,
            health: (20.0, 20, 5.0),
            flash_on_set_health: false,
            game_mode: 0,
            chat: Vec::new(),
            chat_received: 0,
            starling: Default::default(),
            chat_queue: VecDeque::new(),
            signatures: Default::default(),
            chat_previous: None,
            next_chat_index: 0,
            enforces_secure_chat: false,
            services_keys: init.services_keys,
            chat_sessions: HashMap::new(),
            chat_validators: HashMap::new(),
            joining_narrated: None,
            chat_tree: init.chat_tree,
            server_chat_tree: None,
            secure_chat: Default::default(),
            custom_completions: Default::default(),
            players: HashMap::new(),
            tab_players: HashMap::new(),
            tab_game_modes: HashMap::new(),
            own_player_info: std::cell::OnceCell::new(),
            skin_textures: HashMap::new(),
            own_profile: OwnProfile::Idle,
            skins: HashMap::new(),
            skins_revision: 0,
            published_skins: None,
            listed: Default::default(),
            online_mode: false,
            levels: Vec::new(),
            level_players: HashMap::new(),
            level_uuids: HashMap::new(),
            level_entity_uuids: HashMap::new(),
            level_player_infos: HashMap::new(),
            level_player_names: HashMap::new(),
            level_player_textures: HashMap::new(),
            glowing: Default::default(),
            own_invisible: false,
            own_on_fire: false,
            own_arrows: 0,
            own_stingers: 0,
            own_shoulders: [None; 2],
            profile: 0,
            profile_name: String::new(),
            destroying: None,
            destroying_item: None,
            is_destroying: false,
            interaction_swing: [true; 2],
            destroy_delay: 0,
            swap_answer: [false; 2],
            stop_mining: false,
            flat: false,
            death_message: None,
            show_death_screen: true,
            reduced_debug_info: false,
            do_limited_crafting: false,
            player_type: init.player_type,
            synced: vec![None; CREATIVE_SYNCED],
            decode_errors: 0,
            clocks: HashMap::new(),
            default_clock: None,
            overworld_clock: None,
            clock_game_time: 0,
            chunk_center: (0, 0),
            awaiting_viewed_chunk_center: false,
            chunk_light: RemoteLight::default(),
            backlog: VecDeque::new(),
            backlog_since: None,
            server_links: Vec::new(),
            debug_query: Default::default(),
            synced_attributes: HashMap::new(),
        }
    }
}

struct RemoteInit {
    session: sunrise_client_lib::net::Session,
    professions: Arc<sunrise_sim::mobs::villager::ResolvedProfessions>,
    brand: String,
    builtin: Arc<Builtin>,
    status: String,
    lang: Arc<Language>,
    logged_in: bool,
    sent_info: sunrise_protocol::packets::configuration::ClientInformation,
    group_count: sunrise_level::chunk_map::ConnectionGroupCount,
    services_keys: Arc<std::sync::Mutex<ServicesKeys>>,
    chat_tree: sunrise_command::Dispatcher,
    player_type: Option<Arc<MobType>>,
}

use sunrise_gameplay_common::game::command_registries::CommandRegistriesGameExt1 as _;
use sunrise_gameplay_common::game::native_lifecycle_common::NativeLifecycleCommonGameExt1 as _;

use sunrise_gameplay_common::game::side_ops::player::PlayerSideGameExt as _;

use sunrise_gameplay_common::game::tables::WorldTablesExt as _;

use sunrise_gameplay_common::game::GameGameExt1 as _;

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;

use sunrise_gameplay_common::game::entity_initialization_common::EntityInitializationCommonGameExt1 as _;

use sunrise_gameplay_common::game::native_hooks::build_creative_mode_tab_contents::GameHooks as _;
