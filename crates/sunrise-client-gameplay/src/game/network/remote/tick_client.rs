use super::*;

#[cfg(feature = "client")]
use super::super::replica_facts::{LiveReplicaFactSource, ReplicaFacts};
#[cfg(feature = "client")]
use mod_api::EntityId;
#[cfg(feature = "client")]
use sunrise_sim::mobs::MobRides as _;
#[cfg(feature = "client")]
use sunrise_sim::mobs::{MobSyncedWork, mob_synced_ref};
#[cfg(feature = "client")]
use sunrise_sim::store::{
    base::{BaseFlags, EntityBase},
    classes_generated::EntityC,
    key::EntityKey,
    occupant::ClientOccupant,
    riding_authority::{TickEligibility, client_tick},
    synced::types::SlotPose,
};

#[cfg(feature = "client")]
impl crate::game::ClientGame<'_> {
    /// The packet hints overlaid on the live replica store, with every non-player frozen when `frozen_ticks`.
    pub(in crate::game) fn live_fact_source(
        &self,
        frozen_ticks: bool,
    ) -> LiveReplicaFactSource<'_> {
        LiveReplicaFactSource::new(
            self.client.replica_store.view(),
            &self.client.endpoint_facts,
            frozen_ticks,
        )
    }

    /// How the client level ticks the replica `key` this tick: skipped, as a root, or at its ride visit.
    pub(in crate::game) fn client_tick_eligibility(
        &self,
        key: EntityKey,
        frozen: bool,
    ) -> TickEligibility {
        let source = self.live_fact_source(frozen);
        let facts = ReplicaFacts::new(&self.client.replicas, &source);
        client_tick(
            self.client.replica_store.view().riding(),
            ClientOccupant(key),
            &facts,
        )
    }
    /// The old living pose of the replica still bound at `key` takes its current body and turn (a skipped turn, or the observation before Pre); a removed or replaced row takes no write, and the driven mount keeps its prior sample for `drive_mount`.
    fn snap_skipped(
        &mut self,
        lp: &crate::game::ClientTurn,
        key: EntityKey,
        driven: Option<EntityKey>,
    ) {
        if driven != Some(key)
            && let Some(base) = self.replica_base(key)
            && let Some(m) = lp.common.lv.bodies.mobs.get(key)
        {
            let _ = self
                .client
                .replicas
                .snap_living(key, &base, m.head_yaw, m.body_yaw);
        }
    }
    /// The replica store's base row of `key`, copied.
    fn replica_base(&self, key: EntityKey) -> Option<EntityBase> {
        self.client.replica_store.view().base(key).copied()
    }
    /// [`client_fluid_step`] for mob `key`, then its `IN_WATER`/`IN_LAVA` written into the replica base when they changed.
    fn client_mob_fluid_step(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        key: EntityKey,
        fluids: Option<sunrise_sim::mobs::living::Fluids>,
        standing: Option<String>,
        own: Option<i32>,
        fx: &mut Vec<sunrise_sim::mobs::MobEvent>,
    ) {
        let Some(base) = self.replica_base(key) else {
            return;
        };
        let Some(m) = lp.common.lv.bodies.mobs.get_mut(key) else {
            return;
        };
        let Some(synced) = mob_synced_ref(&self.client.replica_store, key) else {
            return;
        };
        let Some((water, lava)) = client_fluid_step(m, &base, synced, fluids, standing, own, fx)
        else {
            return;
        };
        if base.flags.contains(BaseFlags::IN_WATER) == water
            && base.flags.contains(BaseFlags::IN_LAVA) == lava
        {
            return;
        }
        let mut edit = self.client.replica_store.edit();
        if let Some((mut live, _)) = edit.turn_view(key) {
            live.set_in_water(water);
            live.set_in_lava(lava);
        }
        edit.commit();
    }
    /// Clamps a replica's synched health to its maximum after attribute refresh.
    fn clamp_replica_health(&mut self, key: EntityKey, m: &sunrise_sim::mobs::Mob) {
        let store = &self.client.replica_store;
        let (Some(base), Some(cold), Some(body)) =
            (store.base(key), store.cold(key), store.body(key))
        else {
            return;
        };
        let Some(mut work) = MobSyncedWork::lend(base, cold, body) else {
            return;
        };
        work.set_health(work.health().min(m.attrs.max_health));
        let base = *base;
        let mut edit = self.client.replica_store.edit();
        if let Some(mut synced) = edit.synced(ClientOccupant(key)) {
            work.write_back(m, &base, &mut synced);
        }
    }
    /// Whether entity `id` of the client level rides another: its tick is a ride visit.
    pub(in crate::game) fn client_passenger(&self, id: u32) -> bool {
        self.client
            .replicas
            .key_by_wire_i32(id as i32)
            .is_some_and(|key| {
                self.client
                    .replica_store
                    .view()
                    .riding()
                    .is_passenger(ClientOccupant(key))
            })
    }
    /// `Entity.commonTick`'s tickCount for an entity of the client level at its own visit.
    pub(in crate::game) fn count_client_tick(&mut self, id: u32) {
        if let Some(key) = self.client.replicas.key_by_wire_i32(id as i32)
            && let Some(pose) = self.client.replicas.live_pose_mut(key)
        {
            pose.tick_count = pose.tick_count.wrapping_add(1);
        }
    }
    /// Clears the latched display changes of each replica into its display's render state and render version.
    pub(in crate::game) fn consume_display_latches(&mut self) {
        let latched: Vec<EntityKey> = self
            .client
            .replicas
            .iter_wire()
            .filter_map(|(_, key, _)| {
                self.client
                    .replicas
                    .presentation(key)
                    .is_some_and(|p| p.latches.any())
                    .then_some(key)
            })
            .collect();
        for key in latched {
            let Some(presentation) = self.client.replicas.presentation_mut(key) else {
                continue;
            };
            let latches = std::mem::take(&mut presentation.latches);
            presentation.render_version = presentation.render_version.wrapping_add(1);
            self.latch_display(key, latches);
        }
    }
    /// The visit of each entity of the client level whose kind is told no tick: its `Entity.commonTick` counts it here.
    pub(in crate::game::client_side) fn count_untold_client_ticks(
        &mut self,
        lp: &crate::game::ClientTurn,
        running: bool,
        frozen_ticking: &[(EntityKey, EntityId)],
    ) {
        let local = self.client.replicas.local().map(|(key, _)| key);
        let bodies = &lp.common.lv.bodies;
        let counted: Vec<EntityKey> = self
            .client
            .replicas
            .iter_wire()
            .filter_map(|(_, key, _)| {
                (Some(key) != local
                    && bodies.mobs.get(key).is_none()
                    && bodies.projectiles.get(key).is_none()
                    && bodies.tridents.get(key).is_none()
                    && !self.client.display_render.0.contains(key)
                    && (running || frozen_ticking.iter().any(|&(ticking, _)| ticking == key)))
                .then_some(key)
            })
            .collect();
        for key in counted {
            if let Some(pose) = self.client.replicas.live_pose_mut(key) {
                pose.tick_count = pose.tick_count.wrapping_add(1);
            }
        }
    }
    #[inline(always)]
    /// `ClientClockManager.tick`: the clock moves on by the game time that
    /// passed since its last tick, at its rate. A game time the server sets
    /// forward (its sync every second) moves the clock with it.
    pub(in crate::game::client_side) fn remote_clock_tick(
        &mut self,
        lp: &mut crate::game::ClientTurn,
    ) {
        let game_time = self.common.level_data.game_time;
        let Some(r) = self.client.remote.as_mut() else {
            return;
        };
        let delta = game_time - r.clock_game_time;
        r.clock_game_time = game_time;
        for clock in r.clocks.values_mut() {
            let _ = client_level_tick::advance_clock(clock, delta);
        }
        self.sync_remote_clocks(lp);
    }

    /// Mirrors synced remote overworld and level-default clock totals into `ui.clocks` without clobbering Overworld for clockless dimensions.
    pub(in crate::game::client_side) fn sync_remote_clocks(
        &mut self,
        lp: &crate::game::ClientTurn,
    ) {
        let Some(r) = self.client.remote.as_ref() else {
            return;
        };
        if let Some(overworld) = r.overworld_clock {
            self.common.ui.clocks.set_total(
                sunrise_gameplay_common::game::clocks::ClockId::OVERWORLD,
                r.clock_time(Some(overworld)),
            );
        }
        if let Some(default) = r.default_clock {
            self.common
                .ui
                .clocks
                .set_total(lp.common.lv.clock(), r.clock_time(Some(default)));
        }
    }
    /// `ClientPacketListener.tick`'s `LevelLoadTracker.tickClientLoad`: the
    /// player's section is shown once the renderer has its mesh and it is 30%
    /// faded in (without a renderer: once its column and the 8 around it are
    /// lit, then the same fade); when the level is
    /// ready the loading screen closes and the server hears `PlayerLoaded`
    /// (`notifyPlayerLoaded`).
    pub(in crate::game::client_side) fn tick_client_load(
        &mut self,
        lp: &mut crate::game::ClientTurn,
    ) {
        let Some(player) = lp.common.pl.player.as_ref() else {
            return;
        };
        if !self
            .client
            .remote
            .as_ref()
            .is_some_and(|r| r.level_load.is_active())
        {
            return;
        }
        let cam_pos = self.visual_camera_position(lp).unwrap_or([
            player.position.x,
            player.position.y + f64::from(lp.common.pl.eye),
            player.position.z,
        ]);
        let camera = cam_pos.map(|v| v.floor() as i32);
        let camera_y = camera[1];
        // `Util.toMillis(chunkSectionFadeInTime)`.
        let fade_ms = sunrise_client::gfx::fade_millis(self.client.settings.chunk_fade as f32);
        // `LevelRenderer`'s playerCompiledSectionCallback, run once
        // `isSectionCompiledAndVisible(camera)`: the renderer's own mesh and fade
        // for the camera's section. Without a renderer, the section counts as
        // compiled once `LevelExtractor` would compile it
        // (`SectionUpdateTracker.hasAllNeighbors`: its column and the 8 around
        // it lit, as meshing waits for here).
        let shown = self
            .client
            .renderer
            .0
            .as_ref()
            .map(|renderer| renderer.section_compiled_and_visible(camera, fade_ms));
        let (cx, cz) = (camera[0] >> 4, camera[2] >> 4);
        let neighbours_lit = shown.is_none()
            && (-1..=1).all(|dx| {
                (-1..=1).all(|dz| {
                    self.client
                        .streaming
                        .is_lit(cx.wrapping_add(dx), cz.wrapping_add(dz))
                })
            });
        let shape = lp.common.lv.world.shape;
        let check = sunrise_client::level_loading::PlayerCheck {
            outside_build_height: camera_y < shape.min_y || camera_y >= shape.min_y + shape.height,
            spectator: player.spectator,
            alive: player.health.health() > 0.0,
        };
        let now = client_millis();
        // LevelLoadingScreen.tick.
        self.tick_load_progress();
        let Some(r) = self.client.remote.as_mut() else {
            return;
        };
        if r.level_load.wants_player_section() {
            match shown {
                Some(true) => r.level_load.player_section_ready(),
                Some(false) => {}
                None => r.level_load.player_section_compiled(
                    [cx, camera_y >> 4, cz],
                    neighbours_lit,
                    now,
                    fade_ms,
                ),
            }
        }
        r.level_load.tick_client_load(now, check);
        if !r.level_load.is_level_ready(now) {
            return;
        }
        r.level_load.finish();
        if !r.loaded_sent {
            r.loaded_sent = true;
            log::info!(
                "Sunrise: the level around the player was ready {} ms after the play phase began",
                r.starling
                    .play_began
                    .map_or(0, |at| at.elapsed().as_millis())
            );
            self.send(lp, S::PlayerLoaded(Empty));
        }
        // LevelLoadingScreen.onClose.
        self.say_system_now(&sunrise_game_data::text::Text::translate(
            "narrator.ready_to_play",
            &[],
        ));
        self.capture_loaded_world(lp);
    }
    /// `LocalPlayer.tick`'s `Player.tick` work: input, riding, motion and
    /// sleep, and the input `sendChanges` sends for it (`None`: nothing ticked).
    /// `fall_flying_before_hooks` is the flag from before the tick's hooks when the caller
    /// took it before them: a glide a `player_tick_pre` listener starts is then reported as
    /// this tick's start, as a jump-started glide is.
    pub fn tick_local_player(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        entity_collisions: Vec<sunrise_core::geometry::Aabb>,
        sprint_window: i32,
        fall_flying_before_hooks: Option<bool>,
    ) -> Result<Option<u8>> {
        // Player.tick's ItemCooldowns.tick, after Pre and after
        // handleKeybinds: this path replaces `tick_world`'s for a server's
        // client (multiplayer and the default single player), so the entries
        // advance here or the slot stays shaded until the server says the
        // entry ended. `onCooldownEnded` is the plain ItemCooldowns' no-op on
        // a client. Ticking it after the keybinds keeps a held use from
        // trying again a tick before the server's entry ends.
        lp.common.pl.cooldowns.tick();
        // Player.tick's sleep counter (the darkening and the wake-up fade).
        lp.common.pl.sleep_timer = sunrise_gameplay_common::game::tick_sleep_timer(
            lp.common.pl.sleep_timer,
            lp.common.pl.sleeping.is_some(),
        );
        if lp.common.pl.player.is_none() {
            return Ok(None);
        }
        // The LevelLoadingScreen takes the input until the level is ready.
        let loading = self
            .client
            .remote
            .as_ref()
            .is_some_and(|r| r.level_load.is_active());
        let playing = self.client.screen == Screen::Playing && !loading && !self.dialog_open();
        // Starling: the touch controls' stick (game/starling/touch), as a pad's left stick was.
        let stick = self.touch_move_stick();
        let mut keys = if playing {
            self.sample_movement_keys(stick)
        } else {
            Keys::default()
        };
        // A server's anticheat simulates Java's keys: eight directions at full speed
        // (`KeyboardInput.tick`; the server only hears those keys). A stick's own angle and tilt
        // (the touch stick's, a pad's) it refuses move after move. Starling: there the stick
        // presses the keys it points at, or steers (`stick_steer`), or stays analog, as the
        // player picked for the server. Single player and a LAN host keep it analog.
        let mode = self.update_stick_mode();
        if mode != sunrise_client::gamepad::ServerStick::Analog {
            keys.analog = None;
        }
        if stick.is_some() && playing {
            self.stick_used();
        }
        let steer = if mode == sunrise_client::gamepad::ServerStick::Free {
            self.stick_steer(lp, stick.filter(|_| playing))
        } else {
            None
        };
        if steer.is_some() {
            (keys.forward, keys.backward, keys.left, keys.right) = (true, false, false, false);
            keys.analog = None;
        }
        if let Some(r) = self.client.remote.as_mut() {
            r.starling.steer_yaw = steer;
        }
        let mut packet_keys = self.update_movement_input(lp, keys);

        // Starling: the stick of Sunrise's controllers mod comes with that event. On a server it

        // moves as the player picked too: it stayed analog there whatever they picked, and the

        // game never asked them when the server pulled it back (#1391).
        let steer = match packet_keys.analog.filter(|v| *v != keys.direction()) {
            Some(pushed) if playing && pushed != [0.0, 0.0] => {
                self.stick_used();
                let steer = if mode == sunrise_client::gamepad::ServerStick::Free {
                    self.stick_steer(lp, Some(pushed))
                } else {
                    None
                };
                if mode != sunrise_client::gamepad::ServerStick::Analog {
                    packet_keys.analog = None;
                }
                if steer.is_some() {
                    packet_keys.forward = true;
                    packet_keys.backward = false;
                    packet_keys.left = false;
                    packet_keys.right = false;
                }
                if let Some(r) = self.client.remote.as_mut() {
                    r.starling.steer_yaw = steer;
                }
                steer
            }
            _ => steer,
        };
        // LocalPlayer.aiStep -> Tutorial.onInput(this.input): runs after input.tick() and
        // MovementInputUpdateEvent so mod-injected key_presses advance the movement tutorial.
        if playing && crate::game::tutorial::movement_keys_advance_tutorial(&packet_keys) {
            self.client.tutorial.input();
        }
        // LocalPlayer.applyInput and aiStep: watching through another
        // entity, the player does not move itself; its keys still reach the
        // server, whose sneak check lets go of the camera.
        let keys = if self.controls_camera() {
            packet_keys
        } else {
            Keys::default()
        };
        // The held lead's end eases from the look at the start of the tick
        // (`yRotO`/`xRotO`), as the local tick does; `tick` returns before it
        // reaches its own write when this window is a server client.
        self.client.rope_rot_old = (lp.common.pl.yaw, lp.common.pl.pitch);
        // Entity.rideTick: the vehicle ticks first, then its rider, which moves itself
        // from where it sat before (`rider_tick`, in the riding branch below, once its
        // look and the vehicle's fluid shelter are this tick's); positionRider then puts
        // it on the new seat and changes nothing else.
        let old_seat = self
            .local_vehicle()
            .filter(|_| self.client.screen != Screen::Dead)
            .and_then(|_| lp.common.pl.player.as_ref().map(|p| p.position));
        let riding = !matches!(self.client.screen, Screen::Dead) && self.remote_riding();
        let mut rider_movement = None;
        // LocalPlayer.isShiftKeyDown is the input's sneak, riding or not: the tick after a
        // dismount crouches (a passenger never does) on the sneak held to get off.
        if riding && let Some(p) = lp.common.pl.player.as_mut() {
            p.shift_key_down = keys.shift;
        }
        self.client.local_chain_seated.clear();
        if riding {
            self.remote_ride(lp, keys);
        } else {
            self.remote_charge_jump(lp, keys);
        }
        // The chain seated above keeps that seat for the whole player tick, through every later pass.
        let chain_seated = self.client.local_chain_seated.clone();
        // The server sends no passenger's position: they sit where their vehicles are now.
        self.client_position_riders(lp);
        // A boat afloat shelters its passenger's eyes (AbstractBoat.modifyPassengerFluidInteractionBox).
        let boat = self.local_vehicle().and_then(|id| {
            let key = self.client.replicas.key_by_wire_i32(id as i32)?;
            let boat = lp.common.lv.bodies.boats.get(key)?;
            let bounds = self.client.replica_store.view().bounds(key)?;
            Some(sunrise_sim::motion::RiddenBoat {
                under_water: boat.under_water(),
                max_y: bounds.max_position().y,
            })
        });
        let Some(player) = lp.common.pl.player.as_mut() else {
            return Ok(None);
        };
        player.fluids.boat = boat;
        player.is_passenger = riding;
        if !riding {
            self.common.previous_position = player.position;
        }
        let before = (
            player.ground.on_ground,
            [player.velocity.x, player.velocity.y, player.velocity.z],
            [player.position.x, player.position.y, player.position.z],
        );
        let was_flying = player.flying;
        self.sync_player_body(lp);
        self.sync_remote_player_game_mode(lp);

        // Starling: Free Direction moves the player where the stick points, the rotation the

        // server is sent with forward held. After the body's sync, which puts the view's yaw back

        // on the player: before it, the player walked along the view while the server was told

        // the stick's way, and an anticheat pulled every step back (#1086).
        if let Some(yaw) = steer
            && let Some(player) = lp.common.pl.player.as_mut()
        {
            player.yaw = yaw;
        }
        let sleeping = lp.common.pl.sleeping;
        if let Some(at) = sleeping.and_then(|head| self.sleeping_position(lp, head))
            && let Some(player) = lp.common.pl.player.as_mut()
        {
            let from = std::mem::replace(&mut player.position, at);
            if from != at
                && let Ok(id) = u32::try_from(self.own_entity_id(lp))
            {
                self.remote_entity_section_step(lp, id, from, at);
            }
        }
        let walks = self.can_move_local_player(lp);
        let section_scope = self.player_section_scope(lp);
        let swim_listener = self.common.has_swim_eligibility_listener();
        // Release the field borrows for the read-only Game host, then resume the same body.
        macro_rules! motion_world {
            ($side:ident, $player:expr) => {
                MotionWorld {
                    side: &$side,
                    entities: &entity_collisions,
                    player: $player,
                    scene: &mut lp.common.lv.world,
                    assets: &self.common.pack.assets,
                    collision_binding: self.common.collision,
                    resources: self.common.motion,
                    game_time: self.common.level_data.game_time,
                    health_rules: self.common.level_data.health_rules,
                    health: &self.common.health_resources,
                    loop_context: &self.common.loop_context,
                    damage_hooks: &self.common.damage_hooks,
                    tag_items: None,
                    damage_tags: self
                        .client
                        .remote
                        .as_ref()
                        .and_then(|r| r.tag_generation())
                        .expect("a client level has synced tags"),
                    block_registries: None,
                }
            };
        }
        let side_server = self.client_side_meta(&lp.common, &lp.pl);
        let Some(player) = lp.common.pl.player.as_mut() else {
            return Ok(None);
        };
        let body = player.entity_id;
        let was_gliding = fall_flying_before_hooks.unwrap_or(player.fall_flying);
        let dead = self.client.screen == Screen::Dead;
        // LivingEntity.isImmobile: a sleeper lies still, even if its bed's
        // shape is unavailable here; only the server decides when to wake.
        if sleeping.is_some() {
            // Entity.baseTick still samples fluids while sleeping, before LocalPlayer.aiStep.
            let side = client_game_side!(lp; self, side_server);
            player.client_side = true;
            motion_world!(side, player).fluid_base_tick()?;
            if let Some(player) = lp.common.pl.player.as_mut().filter(|p| p.entity_id == body) {
                player.velocity = Vec3::ZERO;
                player.pitch = 0.0;
            }
            if !dead {
                self.tick_local_water_vision(lp);
            }
        } else if walks {
            let side = client_game_side!(lp; self, side_server);
            player.client_side = true;
            // LivingEntity.checkAutoSpinAttack: a Riptide spin that touches a
            // mob ends and bounces back; the server deals the hit.
            player.spin_targets.clear();
            if player.auto_spin_attack_ticks > 0 {
                player.spin_targets.extend(
                    lp.common
                        .lv
                        .bodies
                        .mobs
                        .iter()
                        .filter(|(key, _)| {
                            !self
                                .client
                                .replica_store
                                .view()
                                .base(*key)
                                .is_some_and(EntityBase::is_removed)
                        })
                        .filter_map(|(key, _)| {
                            let wire = self.client.replicas.wire_of_key(key)?;
                            let bounds = self.client.replica_store.view().bounds(key)?;
                            Some((wire.get(), bounds))
                        }),
                );
            }
            let mut motion = motion_world!(side, &mut *player);
            motion.begin_local_tick()?;
            let decision = if swim_listener {
                motion.swim_entry()
            } else {
                None
            };
            let answer = self.ask_swim_entry(lp, decision);
            let side_server = self.client_side_meta(&lp.common, &lp.pl);
            let side = client_game_side!(lp; self, side_server);
            let Some(player) = lp.common.pl.player.as_mut().filter(|p| p.entity_id == body) else {
                return Ok(None);
            };
            let mut motion = motion_world!(side, player);
            motion.finish_fluid_tick(answer)?;
            let keys = motion.prepare_local_sprint(keys)?;
            self.player_sprint_tick(lp, keys, sprint_window, None)?;
            if !lp
                .common
                .pl
                .player
                .as_ref()
                .is_some_and(|p| p.entity_id == body)
            {
                return Ok(None);
            }
            // LocalPlayer.aiStep: water vision reads this tick's `Entity.baseTick`
            // `isEyeInFluid(FluidTags.WATER)` sample and `this.isSpectator()`, before `super.aiStep()`.
            self.tick_local_water_vision(lp);
            let side_server = self.client_side_meta(&lp.common, &lp.pl);
            let side = client_game_side!(lp; self, side_server);
            let Some(player) = lp.common.pl.player.as_mut().filter(|p| p.entity_id == body) else {
                return Ok(None);
            };
            // Only travel writes positions; the fluid and sprint decisions precede this pass.
            let _sections =
                section_scope.map(|scope| scope.begin(&mut self.common.native_lifecycle));
            motion_world!(side, &mut *player).finish_local_tick(keys)?;
            // LocalPlayer.aiStep's makeJump adds a key press to this tick's input.
            packet_keys.jump |= player.was_auto_jump;
        } else {
            // LivingEntity.baseTick counts hurtTime down for a dead or riding
            // player too (controlled_simulation_tick does it otherwise): left
            // at 10, the hurt tilt restarted every frame and shook the camera.
            player.health.advance_clock();
            let side = client_game_side!(lp; self, side_server);
            player.client_side = true;
            let mut passenger = motion_world!(side, player);
            if riding && !dead {
                // The rider moves from its old seat; the new one is its place after.
                let seat = passenger.player.position;
                if let Some(from) = old_seat {
                    passenger.player.position = from;
                }
                passenger.begin_fluid_tick()?;
                let decision = if swim_listener {
                    passenger.swim_entry()
                } else {
                    None
                };
                let answer = self.ask_swim_entry(lp, decision);
                let side_server = self.client_side_meta(&lp.common, &lp.pl);
                let side = client_game_side!(lp; self, side_server);
                let Some(player) = lp.common.pl.player.as_mut().filter(|p| p.entity_id == body)
                else {
                    return Ok(None);
                };
                motion_world!(side, player).finish_rider_base_tick(answer);
                self.remote_rider_sprint(lp, keys, sprint_window)?;
                if !lp
                    .common
                    .pl
                    .player
                    .as_ref()
                    .is_some_and(|p| p.entity_id == body)
                {
                    return Ok(None);
                }
                self.tick_local_water_vision(lp);
                let side_server = self.client_side_meta(&lp.common, &lp.pl);
                let side = client_game_side!(lp; self, side_server);
                let Some(player) = lp.common.pl.player.as_mut().filter(|p| p.entity_id == body)
                else {
                    return Ok(None);
                };
                let _sections =
                    section_scope.map(|scope| scope.begin(&mut self.common.native_lifecycle));
                let mut passenger = motion_world!(side, player);
                let start = passenger.player.position;
                passenger.finish_rider_tick(keys.direction())?;
                rider_movement = Some(passenger.player.position.subtract(start));
                sunrise_world::entity_move::EntityMoveWorld::set_position(&mut passenger, seat)?;
                // LivingEntity.aiStep: a passenger freezes in powder snow too, and the
                // frostbite overlay shows it (#8156).
                passenger.passenger_block_effects_tick()?;
            } else {
                // Entity.baseTick samples fluids even if movement is skipped by death.
                passenger.fluid_base_tick()?;
            }
        }
        // LivingEntity.baseTick reaches LocalPlayer.tickDeath after the fluid update.
        // The last sample is therefore the one taken on death tick 20.
        if dead {
            self.client.chat_ui.death_time = self.client.chat_ui.death_time.saturating_add(1);
            // LivingEntity.tick runs LocalPlayer.aiStep only while `!this.isRemoved()`.
            if !self.local_player_removed_by_death() {
                self.tick_local_water_vision(lp);
            }
        }
        let Some(player) = lp.common.pl.player.as_mut().filter(|p| p.entity_id == body) else {
            return Ok(None);
        };
        self.client
            .client_pick
            .sections
            .get_mut()
            .move_id(body as u32, player.position.components());
        // The server decides fire the window cannot predict (blaze fireballs,
        // fire aspect, lightning): Entity.isOnFire reads the synched flag, so
        // the predicted tick's countdown must not end it while it is set.
        if !player.mod_fire_immune {
            player.fire_ticks = hold_server_fire(
                player.fire_ticks,
                self.client.remote.as_ref().is_some_and(|r| r.own_on_fire),
            );
        }
        // LocalPlayer.onUpdateAbilities: flight turned on or off (a double
        // jump, a spectator, landing) is sent to the server.
        let flying = player.flying;
        // LocalPlayer.aiStep: a glide this client started is sent to the
        // server (ServerboundPlayerCommandPacket START_FALL_FLYING).
        let started_gliding = player.fall_flying && !was_gliding;
        let events = std::mem::take(&mut player.events);
        lp.common.pl.eye += (player.dimensions.eye_height - lp.common.pl.eye) * 0.5;
        for event in events {
            match event {
                sunrise_sim::motion::MotionEvent::Emission {
                    position,
                    state,
                    muffled,
                } => {
                    let at = [position.x, position.y, position.z];
                    let sound = self.own_block_sound(lp, at, state, mod_api::BlockSoundCause::Step);
                    // Player.playStepSound: muffled under the swim sound in water.
                    let (volume, pitch) = if muffled {
                        (sound.volume * 0.05, sound.pitch * 0.8)
                    } else {
                        (sound.volume * 0.15, sound.pitch)
                    };
                    self.play_client_player_sound(lp, sound.event.as_str(), volume, pitch);
                }
                sunrise_sim::motion::MotionEvent::Swim { volume, pitch } => {
                    self.play_client_player_sound(
                        lp,
                        "minecraft:entity.player.swim",
                        volume,
                        pitch,
                    );
                }
                // Entity.doWaterSplashEffect on the client's own level: the
                // server's splash skips this player (Player.playSound), and
                // its particles are the client's own.
                sunrise_sim::motion::MotionEvent::Splash {
                    high_speed,
                    volume,
                    pitch,
                } => {
                    let name = if high_speed {
                        "minecraft:entity.player.splash.high_speed"
                    } else {
                        "minecraft:entity.player.splash"
                    };
                    self.play_client_player_sound(lp, name, volume, pitch);
                }
                sunrise_sim::motion::MotionEvent::SplashParticle {
                    bubble,
                    position,
                    velocity,
                } => {
                    use sunrise_level::particle_options::{ParticleOptions, ParticleType};
                    let kind = if bubble {
                        ParticleType::Bubble
                    } else {
                        ParticleType::Splash
                    };
                    self.client.particles.0.add(
                        &ParticleOptions::simple(kind),
                        [position.x, position.y, position.z],
                        [velocity.x, velocity.y, velocity.z],
                    );
                }
                sunrise_sim::motion::MotionEvent::Chime { volume, pitch } => {
                    self.play_client_player_sound(
                        lp,
                        "minecraft:block.amethyst_block.chime",
                        volume,
                        pitch,
                    );
                }
                // NetherPortalBlock.entityInside on the client's own level:
                // the portal overlay and its trigger sound (the server moves
                // the player).
                sunrise_sim::motion::MotionEvent::InsidePortal { .. } => {
                    self.client_inside_nether_portal(lp);
                }
                // HoneyBlock.maybeDoSlideEffects on the client's own level:
                // the slide sound, heard here (LocalPlayer.playSound); the
                // particles come from the server's event 53.
                sunrise_sim::motion::MotionEvent::HoneySlide { sound: true, .. } => {
                    self.play_client_player_sound(
                        lp,
                        "minecraft:block.honey_block.slide",
                        1.0,
                        1.0,
                    );
                }
                // LivingEntity.causeFallDamage and HoneyBlock.fallOn on the
                // client's own level: the fall and honey sounds are heard here
                // (LocalPlayer.playSound); the server's copy skips this player
                // (Player.playSound).
                sunrise_sim::motion::MotionEvent::Fall(event) => self.block_fall(lp, event),
                _ => {}
            }
        }
        // A stand riding the player follows this move (tickPassenger).
        self.seat_own_stands(lp);
        // Other players on this player (possibly through a plugin seat) follow this tick too;
        // the full pass only when something rides this player.
        if self.client.replicas.local().is_some_and(|(key, _)| {
            self.client
                .replica_store
                .view()
                .riding()
                .has_passengers(ClientOccupant(key))
        }) {
            self.client.local_chain_seated = chain_seated;
            self.client_position_riders(lp);
        }
        // The server owns health and hunger.
        self.apply_remote_health(lp);
        self.tick_avatar(lp, before, false);
        // LivingEntity.tick: a sleeper's xRot is 0.
        if sleeping.is_some() {
            lp.common.pl.pitch = 0.0;
            self.snap_player_model_pitch(lp);
        }
        // The player's own model (third person, the inventory's preview).
        self.tick_player_model_with_rider_movement(lp, rider_movement);
        if !dead {
            self.remote_tick_using(lp);
        }
        if flying != was_flying {
            if self.client.remote.is_some() {
                lp.common.pl.abilities.flying = flying;
            }
            self.send(
                lp,
                S::PlayerAbilities(play::PlayerAbilitiesRequest {
                    flags: if flying { 2 } else { 0 },
                }),
            );
        }
        if started_gliding {
            let id = self.client.remote.as_ref().map_or(0, |r| r.entity_id);
            self.send(
                lp,
                S::PlayerCommand(play::PlayerCommand {
                    id,
                    action: 6,
                    data: 0,
                }),
            );
        }
        // LocalPlayer.sendChanges sends the final key presses, not the move vector.
        Ok(Some(
            u8::from(packet_keys.forward)
                | u8::from(packet_keys.backward) << 1
                | u8::from(packet_keys.left) << 2
                | u8::from(packet_keys.right) << 3
                | u8::from(packet_keys.jump) << 4
                | u8::from(packet_keys.shift) << 5
                | u8::from(packet_keys.sprint) << 6,
        ))
    }
    /// `LocalPlayer.aiStep` (877-883): water vision reads the local body's `Entity::baseTick`
    /// `isEyeInFluid(FluidTags.WATER)` sample and `this.isSpectator()`.
    pub(in crate::game::client_side) fn tick_local_water_vision(
        &mut self,
        lp: &mut crate::game::ClientTurn,
    ) {
        let in_water = lp
            .common
            .pl
            .player
            .as_ref()
            .is_some_and(|p| p.is_eye_in_fluid(sunrise_sim::motion::WATER));
        self.client
            .fog
            .tick(in_water, self.own_player_is_spectator(lp));
    }
    /// One client tick while connected (Minecraft.tick with a ClientLevel).
    pub fn tick_remote(&mut self, lp: &mut crate::game::ClientTurn) -> Result<()> {
        // The particle hook follows the enabled mods before anything this tick can add a
        // particle: the level's packets and ambience, frozen ticks and the first tick included.
        self.sync_render_hooks();
        self.tick_remote_level(lp)?;
        // The rockets boosting this player tick after it, also while it waits
        // for chunks.
        self.tick_own_rockets(lp);

        // Far tiles the samplers asked for (`lod_net`).
        if let Some(r) = &self.client.remote {
            r.session.send_far_terrain();
        }
        // Minecraft.tick sends this even when the player cannot tick yet,
        // including while waiting for chunks. Keep it outside early returns.
        if self.client.remote.as_ref().is_some_and(Remote::has_level) {
            self.send(lp, S::ClientTickEnd(Empty));
            if let Some(r) = self.client.remote.as_mut() {
                r.starling.tick_ended();
            }
        }
        Ok(())
    }
    /// Humanoid held arm poses, selected at the frame's extraction from the equipment and use state
    /// the tick set (`AvatarRenderer.extractRenderState` → `getArmPose`).
    pub fn extract_remote_arm_poses(&mut self, lp: &mut crate::game::ClientTurn) {
        let keys: Vec<EntityKey> = lp
            .common
            .lv
            .bodies
            .mobs
            .iter()
            .map(|(key, _)| key)
            .collect();
        for key in keys {
            let Some(wire) = self.client.replicas.wire_of_key(key) else {
                continue;
            };
            let Some(m) = lp.common.lv.bodies.mobs.get(key) else {
                continue;
            };
            if !sunrise_sim::mobs::anim::extracts_humanoid(m) {
                continue;
            }
            let Some(synced) = mob_synced_ref(&self.client.replica_store, key) else {
                continue;
            };
            let using_off_hand = synced.using_off_hand();
            // Extraction also runs while the world is frozen: derive the use
            // animation from the current equipment rather than last tick's state.
            if &*m.kind.id != "minecraft:player" {
                let slot = if using_off_hand {
                    sunrise_items::equipment::OFFHAND
                } else {
                    sunrise_items::equipment::MAINHAND
                };
                let animation = (m.extra.using_item > 0)
                    .then(|| m.extra.slot_stack(slot))
                    .flatten()
                    .map_or_else(Default::default, |stack| self.item_use_animation(lp, stack));
                if let Some(m) = lp.common.lv.bodies.mobs.get_mut(key) {
                    m.extra.use_animation = animation;
                }
            }
            let Some(m) = lp.common.lv.bodies.mobs.get(key) else {
                continue;
            };
            let poses = self.held_arm_poses(lp, wire.get(), m, synced);
            let charge_duration = (&*m.kind.id != "minecraft:player").then(|| {
                let using_slot = if using_off_hand {
                    sunrise_items::equipment::OFFHAND
                } else {
                    sunrise_items::equipment::MAINHAND
                };
                m.extra.slot_stack(using_slot).map_or(25, |stack| {
                    sunrise_gameplay_common::game::CommonGame::charge_ticks(stack).max(1)
                }) as i32
            });
            if let Some(m) = lp.common.lv.bodies.mobs.get_mut(key) {
                m.extra.held_arm_pose = poses;
                if let Some(duration) = charge_duration {
                    m.extra.ints[5] = duration;
                }
            }
        }
    }
    /// `Level.tickBlockEntities` on a client: the block entities' animations
    /// and client ticks, and the moving pistons' pushes.
    pub fn tick_remote_block_entities(&mut self, lp: &mut crate::game::ClientTurn) {
        self.tick_client_block_entities(lp);
        self.with_level(lp, |b, level, ticks| {
            b.client_tick_block_entities(level, ticks);
        });
        let pushes = std::mem::take(&mut lp.common.lv.block_ticks.piston_pushes);
        self.push_piston_entities(lp, pushes);
        self.sync_moving_pistons(lp);
    }
    /// `ClientLevel.tickEntities`: a frozen level only ticks the players
    /// (`TickRateManager.isEntityFrozen`); the section index takes each crossing at its entity's
    /// turn.
    pub fn tick_remote_entities(&mut self, lp: &mut crate::game::ClientTurn, running: bool) {
        self.tick_remote_entity_turns(lp, running);
        self.drain_and_compact_replicas(lp);
    }
    fn drain_and_compact_replicas(&mut self, lp: &mut crate::game::ClientTurn) {
        let notices = self
            .client
            .replica_store
            .notices_mut()
            .drain_released()
            .len();
        let departures = self
            .client
            .replica_store
            .departures_mut()
            .drain_released()
            .len();
        let drained = (notices + departures).min(u32::MAX as usize) as u32;
        if drained == 0 && self.client.compact_churn < 64 {
            return;
        }
        self.client.compact_churn = self.client.compact_churn.saturating_add(drained);
        if self.client.compact_churn >= 64 && self.client.replica_store.barrier().can_compact() {
            self.client.compact_churn = 0;
            let _ = self.client.replica_store.compact();
            let barrier = self.client.replica_store.barrier();
            let _ = lp.common.lv.bodies.compact(barrier);
            let _ = self.client.replicas.compact(barrier);
            let _ = self.client.display_render.0.compact(barrier);
        }
    }
    pub(in crate::game::client_side) fn tick_remote_entity_turns(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        running: bool,
    ) {
        use sunrise_gameplay_common::game::native_ticks::{PLAYER, TickKind};

        let frozen_ticking: Vec<(EntityKey, EntityId)> = if running {
            Vec::new()
        } else {
            self.client
                .remote
                .as_ref()
                .map(|r| {
                    self.client
                        .replicas
                        .iter_wire()
                        .filter_map(|(wire, key, _)| {
                            self.entity_ticks_while_frozen(lp, r, wire.get())
                                .then_some((key, wire))
                        })
                        .collect()
                })
                .unwrap_or_default()
        };
        // Mobs, players, projectiles, tridents and displays count in their own loops; the rest here.
        self.count_untold_client_ticks(lp, running, &frozen_ticking);
        self.consume_display_latches();
        self.tick_displays(lp, running);
        // The mount this client steers ticks in `remote_ride`, as its authoritative side.
        let driven = self
            .client
            .replicas
            .local()
            .and_then(|(local, _)| {
                let source = self.live_fact_source(false);
                let facts = ReplicaFacts::new(&self.client.replicas, &source);
                self.client
                    .replica_store
                    .view()
                    .riding()
                    .direct_controlled_vehicle(ClientOccupant(local), &facts)
                    .map(ClientOccupant::key)
            })
            .filter(|&vehicle| self.controls_vehicle(vehicle));
        // Each living body takes its old pose in its own turn, the driven mount in `drive_mount` after reading its prior position.
        let mobs = &lp.common.lv.bodies.mobs;
        let steps_own_living = |key: EntityKey| mobs.get(key).is_some();
        if running {
            let displays = &self.client.display_render.0;
            self.client
                .replicas
                .advance_old_poses(&self.client.replica_store.view(), |key| {
                    displays.contains(key) || steps_own_living(key)
                });
            for i in self.client.interactions.values_mut() {
                crate::game::client_side::interactions::snapshot_previous(i);
            }
            self.tick_remote_ominous_item_spawners(lp);
        } else {
            // ClientLevel.tickPassenger: non-players in a player-bearing passenger tree still tick.
            for &(key, wire) in &frozen_ticking {
                if !self.client.display_render.0.contains(key)
                    && !steps_own_living(key)
                    && let Some(base) = self.replica_base(key)
                    && let Some(pose) = self.client.replicas.live_pose_mut(key)
                {
                    pose.advance_old(&base);
                }
                if let Some(i) = self.client.interactions.get_mut(&(wire.get() as i32)) {
                    crate::game::client_side::interactions::snapshot_previous(i);
                }
            }
        }
        // EntityTickEvent.Pre and .Post bracket each mob and remote player right around its own turn below.
        let mut round = self.native_tick_round(lp);
        let told = round.told_listening();
        let mob_keys: Vec<EntityKey> = lp
            .common
            .lv
            .bodies
            .mobs
            .iter()
            .map(|(key, _)| key)
            .collect();
        // Fluid contact of the displayed entities (#1591), `Entity.isInRain` for wolves, and the block under each mob.
        let (mut fluids, mut rain, mut standings, mut water_fx) = {
            let r = self
                .client
                .remote
                .as_mut()
                .expect("remote entity tick without remote state");
            (
                std::mem::take(&mut r.tick_fluids),
                std::mem::take(&mut r.tick_rain),
                std::mem::take(&mut r.tick_standings),
                std::mem::take(&mut r.tick_water_fx),
            )
        };
        let thundering = {
            let side = self.client_mob_side(lp);
            let actors = crate::game::client_side::scoreboard_client::ClientActors::new(
                &self.client,
                &lp.common.lv,
            );
            let w = self.client_mob_world_base(lp, &[], &side, &actors);
            let players = self.client.remote.as_ref().map(|r| &r.level_players);
            fluids.clear();
            fluids.extend(lp.common.lv.bodies.mobs.iter().map(|(key, m)| {
                let wire = self.client.replicas.wire_of_key(key)?;
                let ticks = running
                    || players.is_some_and(|p| p.contains_key(&(wire.get() as i32)))
                    || self
                        .client
                        .remote
                        .as_ref()
                        .is_some_and(|r| self.entity_ticks_while_frozen(lp, r, wire.get()));
                if !ticks {
                    return None;
                }
                let base = self.replica_base(key)?;
                Some(w.fluids(m.bounds(&base), m.eye_y(&base)))
            }));
            rain.clear();
            rain.extend(lp.common.lv.bodies.mobs.iter().map(|(key, m)| {
                m.species() == sunrise_sim::mobs::Species::Wolf
                    && self
                        .replica_base(key)
                        .is_some_and(|base| sunrise_sim::mobs::tame::in_rain(m, &base, &w))
            }));
            standings.clear();
            standings.extend(lp.common.lv.bodies.mobs.iter().map(|(key, m)| {
                sunrise_client::mobs::cem::tracks_standing(&m.kind.id)
                    .then(|| {
                        let base = self.replica_base(key)?;
                        let at = base.position();
                        let (x, y, z) = (
                            at.x.floor() as i32,
                            (at.y - 0.0001).floor() as i32,
                            at.z.floor() as i32,
                        );
                        Some(w.block_name(x, y, z).to_owned())
                    })
                    .flatten()
            }));
            w.thundering
        };
        // The window's own player already splashes from its motion tick.
        let own = self.client.remote.as_ref().map(|r| r.entity_id);
        for (i, &key) in mob_keys.iter().enumerate() {
            // When Pre is subscribed, each entity takes its fluid step in its own turn after Pre.
            if round.pre() && fluids[i].is_some() && driven != Some(key) {
                continue;
            }
            self.client_mob_fluid_step(
                lp,
                key,
                fluids[i].take(),
                standings[i].take(),
                own,
                &mut water_fx,
            );
        }
        let game_time = self.level_data.game_time;
        // `AbstractPiglin.isConverting`: the dimension is not piglin safe.
        let nether = !self.dimension_type(lp).piglins_zombify;
        // What a wither's side heads can look at, by network entity id: the mobs and the player.
        let wither_targets: Vec<(i32, [f64; 3], f64)> = if lp
            .common
            .lv
            .bodies
            .mobs
            .iter()
            .any(|(_, m)| m.species() == sunrise_sim::mobs::Species::Wither)
        {
            let own = self
                .client
                .remote
                .as_ref()
                .zip(self.common.eye_position(&lp.common))
                .map(|(r, eye)| (r.entity_id, eye, eye[1]));
            lp.common
                .lv
                .bodies
                .mobs
                .iter()
                .filter_map(|(key, m)| {
                    let wire = self.client.replicas.wire_of_key(key)?;
                    let base = self.replica_base(key)?;
                    Some((
                        wire.get() as i32,
                        base.position().components(),
                        m.eye_y(&base),
                    ))
                })
                .chain(own)
                .collect()
        } else {
            Vec::new()
        };
        // ExperienceOrb.followNearbyPlayer: the players an orb may go for, as entity id, feet and the point `eyeHeight / 2` above them.
        let followed: Vec<(u32, [f64; 3], [f64; 3])> = {
            let own_id = u32::try_from(self.own_entity_id(lp));
            let own = lp
                .common
                .pl
                .player
                .as_ref()
                .filter(|p| !p.health.dead_or_dying() && !p.spectator)
                .zip(own_id.ok())
                .map(|(p, id)| {
                    let feet = [p.position.x, p.position.y, p.position.z];
                    let eye = f64::from(p.dimensions.eye_height);
                    (id, feet, [feet[0], feet[1] + eye / 2.0, feet[2]])
                });
            let this = &*self;
            let others = this.client.remote.as_ref().into_iter().flat_map(|r| {
                lp.common.lv.bodies.mobs.iter().filter_map(move |(key, m)| {
                    let wire = this.client.replicas.wire_of_key(key)?;
                    let id = wire.get() as i32;
                    let synced = mob_synced_ref(&this.client.replica_store, key)?;
                    if !synced.alive()
                        || !r.level_players.contains_key(&id)
                        || r.remote_player_info_game_mode(id) == Some(SPECTATOR)
                    {
                        return None;
                    }
                    let base = this.replica_base(key)?;
                    let feet = base.position().components();
                    Some((
                        wire.get(),
                        feet,
                        [feet[0], feet[1] + (m.eye_y(&base) - feet[1]) / 2.0, feet[2]],
                    ))
                })
            });
            own.into_iter().chain(others).collect()
        };
        // Cat.handleLieDown: the sleeping players a lying cat can lie on top of.
        let sleepers: Vec<sunrise_core::geometry::Aabb> = self
            .client
            .remote
            .as_ref()
            .map(|r| {
                lp.common
                    .lv
                    .bodies
                    .mobs
                    .iter()
                    .filter_map(|(key, m)| {
                        let wire = self.client.replicas.wire_of_key(key)?;
                        (r.level_players.contains_key(&(wire.get() as i32)) && m.extra.ints[1] != 0)
                            .then(|| self.replica_base(key))
                            .flatten()
                    })
                    .map(|base| {
                        let p = base.position();
                        sunrise_core::geometry::Aabb::new(
                            sunrise_core::geometry::Vec3::new(p.x - 0.1, p.y, p.z - 0.1),
                            sunrise_core::geometry::Vec3::new(p.x + 0.1, p.y + 0.2, p.z + 0.1),
                        )
                    })
                    .chain(lp.common.pl.sleeping.map(|bed| {
                        let p = sunrise_core::geometry::Vec3::new(
                            f64::from(bed[0]) + 0.5,
                            f64::from(bed[1]) + 0.6875,
                            f64::from(bed[2]) + 0.5,
                        );
                        sunrise_core::geometry::Aabb::new(
                            sunrise_core::geometry::Vec3::new(p.x - 0.1, p.y, p.z - 0.1),
                            sunrise_core::geometry::Vec3::new(p.x + 0.1, p.y + 0.2, p.z + 0.1),
                        )
                    }))
                    .collect()
            })
            .unwrap_or_default();
        if self.client.remote.is_none() {
            return;
        }
        let mut using = Vec::new();
        let mut mob_fx = water_fx;
        let tick_listened = mod_api::__private::listened(mod_api::HookId::PlayerTickPre)
            || mod_api::__private::listened(mod_api::HookId::PlayerTickPost);
        for (slot, rain) in rain.iter().copied().enumerate() {
            let key = mob_keys[slot];
            let Some(wire) = self.client.replicas.wire_of_key(key) else {
                continue;
            };
            if lp.common.lv.bodies.mobs.get(key).is_none() {
                continue;
            }
            let id = wire.get();
            let player = self
                .client
                .remote
                .as_ref()
                .unwrap()
                .level_players
                .contains_key(&(id as i32));
            let eligibility = self.client_tick_eligibility(key, !running);
            let ticks_frozen = running
                || player
                || self
                    .client
                    .remote
                    .as_ref()
                    .is_some_and(|r| self.entity_ticks_while_frozen(lp, r, id));
            let passenger = match eligibility {
                TickEligibility::Skip => {
                    self.snap_skipped(lp, key, driven);
                    continue;
                }
                TickEligibility::Root => false,
                TickEligibility::Passenger if ticks_frozen => true,
                TickEligibility::Passenger => {
                    self.snap_skipped(lp, key, driven);
                    continue;
                }
            };
            // A passenger's ride visit counts it before its own Pre is told, whatever it answers.
            if passenger {
                self.count_client_tick(id);
            }
            if round.canceled(id) {
                self.snap_skipped(lp, key, driven);
                continue;
            }
            let kind = told.then(|| {
                if player {
                    TickKind::Fixed(PLAYER)
                } else {
                    TickKind::Mob(lp.common.lv.bodies.mobs.get(key).unwrap().kind.clone())
                }
            });
            if let Some(kind) = &kind
                && round.pre()
            {
                // `ClientLevel.tickNonPassenger` sets the old pose before Pre, which may read it.
                self.snap_skipped(lp, key, driven);
                let ticks = self.native_tick_pre_one(lp, &mut round, id, kind.id());
                if !ticks || lp.common.lv.bodies.mobs.get(key).is_none() {
                    self.snap_skipped(lp, key, driven);
                    continue;
                }
                self.client_mob_fluid_step(
                    lp,
                    key,
                    fluids[slot].take(),
                    standings[slot].take(),
                    own,
                    &mut mob_fx,
                );
            }
            // A root's own visit, once its Pre let it through.
            if !passenger {
                self.count_client_tick(id);
            }
            // The mount this client steers already ran its own tick and pose in `remote_ride`: only its effects and Post are left.
            if driven == Some(key) {
                if let Some(m) = lp.common.lv.bodies.mobs.get_mut(key) {
                    super::super::potions::client_tick_effects(
                        &mut m.extra.client_effects,
                        &mut m.extra.darkness_blend,
                    );
                }
                if let Some(kind) = &kind
                    && round.post()
                {
                    self.native_tick_post_one(lp, &round, id, kind.id());
                }
                continue;
            }
            let animation =
                if player && lp.common.lv.bodies.mobs.get(key).unwrap().extra.using_item > 0 {
                    let extra = &lp.common.lv.bodies.mobs.get(key).unwrap().extra;
                    let Some(using_off_hand) = mob_synced_ref(&self.client.replica_store, key)
                        .map(|synced| synced.using_off_hand())
                    else {
                        continue;
                    };
                    let slot = if using_off_hand {
                        sunrise_items::equipment::OFFHAND
                    } else {
                        sunrise_items::equipment::MAINHAND
                    };
                    extra
                        .slot_stack(slot)
                        .map_or_else(Default::default, |stack| self.item_use_animation(lp, stack))
                } else {
                    Default::default()
                };
            let player_ref = tick_listened
                .then(|| {
                    let uuid = *self
                        .client
                        .remote
                        .as_ref()?
                        .level_players
                        .get(&(id as i32))?;
                    self.client_player_ref(uuid)
                })
                .flatten();
            let spectator_player =
                player
                    && self.client.remote.as_ref().is_some_and(|r| {
                        r.remote_player_info_game_mode(id as i32) == Some(SPECTATOR)
                    });
            let Some(mut base) = self.replica_base(key) else {
                continue;
            };
            let Some(m) = lp.common.lv.bodies.mobs.get_mut(key) else {
                continue;
            };
            let Some(synced) = mob_synced_ref(&self.client.replica_store, key) else {
                continue;
            };
            // The effective pre-motion pose, once per tick after Pre, which may have moved the body.
            let Some(old) = self
                .client
                .replicas
                .snap_living(key, &base, m.head_yaw, m.body_yaw)
            else {
                continue;
            };
            let section_from = base.position();
            if player {
                // AvatarRenderer.extractRenderState: isSpectator, from the player list.
                m.extra.spectator = spectator_player;
            }
            // `Entity.deltaMovementOnPreviousTick`: the elytra's flight yaw lerps from it.
            m.extra.previous_velocity = base.velocity;
            m.previous_limb_speed = m.limb_speed;
            base.tick_count = base.tick_count.wrapping_add(1);
            if m.species() == sunrise_sim::mobs::Species::Rabbit {
                sunrise_sim::mobs::rabbit::base_tick(m, &base, synced);
            }
            if sunrise_sim::mobs::equine::is_equine(m.species())
                && !sunrise_sim::mobs::camel::is_camel(m.species())
                && !sunrise_sim::mobs::llama::is_llama(m.species())
            {
                sunrise_sim::mobs::equine::tail_tick(m);
            }
            if m.species() == sunrise_sim::mobs::Species::Creeper {
                sunrise_sim::mobs::hostile::creeper_client_tick(m, synced);
            }
            if matches!(
                m.species(),
                sunrise_sim::mobs::Species::Guardian | sunrise_sim::mobs::Species::ElderGuardian
            ) {
                sunrise_sim::mobs::guardian::client_tick(m);
            }
            // PolarBear.tick: the stand animation follows the synched flag.
            if m.species() == sunrise_sim::mobs::Species::PolarBear {
                sunrise_sim::mobs::polar_bear::client_tick(m);
            }
            // The particles these mobs' own ticks draw on the client side.
            {
                use sunrise_sim::mobs::{
                    Species as S, cube, illager, illusioner, nautilus, tame, wither,
                };
                match m.species() {
                    S::Wolf => tame::client_tick(m, &base, synced, rain, &mut mob_fx),
                    S::Slime | S::MagmaCube | S::SulfurCube => {
                        cube::client_tick(m, &base, &mut mob_fx)
                    }
                    S::Nautilus | S::ZombieNautilus => nautilus::client_tick(m, &base, &mut mob_fx),
                    S::Illusioner => {
                        illusioner::client_tick(m, &base, synced, &mut mob_fx);
                        illager::cast_particles(m, &base, &mut mob_fx);
                    }
                    S::Evoker => illager::cast_particles(m, &base, &mut mob_fx),
                    S::Wither => {
                        wither::client_smoke(m, &base, &mut mob_fx);
                        // `getInvulnerableTicks() > 0`: the charge's cloud,
                        // after the heads' smoke as in `aiStep`.
                        wither::charging_particles(m, &base, &mut mob_fx);
                    }
                    _ => {}
                }
            }
            if m.invulnerable > 0 {
                m.invulnerable -= 1;
            }
            if m.hurt_time > 0 {
                m.hurt_time -= 1;
            }
            if m.extra.max_health_dirty {
                m.extra.max_health_dirty = false;
                self.clamp_replica_health(key, m);
            }
            if mob_synced_ref(&self.client.replica_store, key).is_some_and(|synced| !synced.alive())
            {
                m.death_time += 1;
            }
            // LivingEntity.updateSwingTime.
            m.anim.attack_anim_o = m.anim.attack_anim;
            sunrise_sim::mobs::ai::tick_swing(m);
            // Entity.tick: the SteppedInterpolationHandler's step.
            if let Some(at) = self
                .client
                .replicas
                .live_pose_mut(key)
                .and_then(|p| p.stepped.as_mut())
                .and_then(|s| s.interpolate())
            {
                let pos = Vec3::new(at.position[0], at.position[1], at.position[2]);
                base.yaw = at.yaw;
                base.pitch = at.pitch;
                {
                    let mut edit = self.client.replica_store.edit();
                    edit.set_position(ClientOccupant(key), pos);
                    if let Some((mut live, _)) = edit.turn_view(key) {
                        live.set_rotation(at.yaw, at.pitch);
                    }
                }
                if let Some(stepped) = self.replica_base(key) {
                    let ticks = base.tick_count;
                    base = stepped;
                    base.tick_count = ticks;
                }
            }
            // `ClientLevel.tickNonPassenger`'s `commonTick` interpolated the
            // entity before `Player.tick`, which `Pre` precedes.
            if let Some(player) = player_ref {
                self.native_player_tick_pre(lp, mod_api::__private::PlayerTickPreCall { player });
            }
            let Some(m) = lp.common.lv.bodies.mobs.get_mut(key) else {
                continue;
            };
            let Some(synced) = mob_synced_ref(&self.client.replica_store, key) else {
                continue;
            };
            // LivingEntity.baseTick's tickEffects, inside this tick (after its Pre, and a
            // player's tick Pre): its effects count down and fade.
            super::super::potions::client_tick_effects(
                &mut m.extra.client_effects,
                &mut m.extra.darkness_blend,
            );
            // LivingEntity.aiStep: the head's own interpolation.
            if let Some(pose) = self.client.replicas.live_pose_mut(key)
                && let Some(head) = pose.head_step.as_mut()
            {
                let next = head.step(pose.head_yaw);
                pose.head_yaw = next;
                m.head_yaw = next;
            }
            // Fox.tick: the head tilt and crouch follow the synched flags.
            if m.species() == sunrise_sim::mobs::Species::Fox {
                sunrise_sim::mobs::fox::client_tick(m);
            }
            // Cat.tick: the lying and relaxing amounts follow the synched flags.
            if m.species() == sunrise_sim::mobs::Species::Cat {
                m.anim.vo = m.anim.v;
                sunrise_sim::mobs::tame::cat_amounts(m, synced);
                sunrise_sim::mobs::tame::cat_lying_on_sleeper(m, &base, &sleepers);
            }
            // Chicken.aiStep: the wings follow the server's on-ground flag.
            if m.species() == sunrise_sim::mobs::Species::Chicken {
                sunrise_sim::mobs::farm::chicken_flap(m, &base);
            }
            // Parrot.calculateFlapping: the wings follow the server's
            // on-ground flag and the shoulder it sits on (the glide is the
            // server's).
            if m.species() == sunrise_sim::mobs::Species::Parrot {
                sunrise_sim::mobs::parrot::flap(m, &base, self.mob_rides().vehicle(id).is_some());
            }
            // LivingEntity.updatingUsingItem: the ticks the item has been
            // used before this one. Another player's use particles; a mob's
            // drawn bow only needs the count (its pull follows it).
            if player {
                // AvatarRenderer.getArmPose: the used item's use animation
                // poses the arm.
                m.extra.use_animation = animation;
            }
            if m.extra.using_item > 0 {
                if player {
                    let item = if synced.using_off_hand() {
                        m.extra.slot_stack(sunrise_items::equipment::OFFHAND)
                    } else {
                        m.extra.slot_stack(sunrise_items::equipment::MAINHAND)
                    }
                    .map(|s| s.item.clone());
                    if let Some(item) = item {
                        let eye = m.eye_height();
                        let at = base.position().components();
                        using.push((
                            item,
                            m.extra.using_item as u32 - 1,
                            at,
                            eye,
                            base.pitch,
                            base.yaw,
                        ));
                    }
                }
                m.extra.using_item += 1;
            }
            // Squid.aiStep runs before the body control reads its yaw.
            sunrise_sim::mobs::aquatic::squid_client_step(m, &mut base, synced, &mut mob_fx);
            // LivingEntity.tick's tickHeadTurn: a mob's BodyRotationControl, a player's walk and look.
            if player {
                remote_player_head_turn(m, &base, old);
                // LivingEntity.tick: the glide count, wings and swim amount.
                m.tick_avatar_pose(&base, synced, base.flags.contains(BaseFlags::IN_WATER), old);
                // LivingEntity.tick: a sleeper's xRot is 0.
                if m.extra.ints[1] != 0 {
                    base.pitch = 0.0;
                }
            } else if synced.alive() {
                match sunrise_sim::mobs::ai::client_body_control(
                    m,
                    &base,
                    synced,
                    &self.mob_rides(),
                    old,
                ) {
                    None => remote_player_head_turn(m, &base, old),
                    Some(true) => {
                        if let Some(pose) = self.client.replicas.live_pose_mut(key) {
                            pose.old_body_yaw = 0.0;
                        }
                    }
                    Some(false) => {}
                }
            }
            // WalkAnimationState.update from the horizontal distance.
            let d = sunrise_core::geometry::length(
                base.position().x - old.pos.x,
                base.position().z - old.pos.z,
            ) as f32;
            let (target, factor) = if m.species() == sunrise_sim::mobs::Species::Frog {
                (sunrise_sim::mobs::frog::walk_target(m, d), 0.4)
            } else if sunrise_sim::mobs::camel::is_camel(m.species()) {
                sunrise_sim::mobs::camel::walk_target(m, d)
            } else {
                ((d * 4.0).min(1.0), 0.4)
            };
            m.limb_speed += (target - m.limb_speed) * factor;
            m.limb_position += m.limb_speed;
            if m.species() == sunrise_sim::mobs::Species::Rabbit {
                sunrise_sim::mobs::rabbit::post_tick(m);
            }
            if m.species() == sunrise_sim::mobs::Species::Bat {
                sunrise_sim::mobs::bat::setup_animation_states(m, &base);
            }
            // The animation states a server computes in its own `ai_step`,
            // and the particles vanilla draws on the client.
            sunrise_sim::mobs::sync::client_tick(m, &base, synced, old, game_time, &mut mob_fx);
            match m.species() {
                // WitherBoss.aiStep: the side heads turn toward their targets.
                sunrise_sim::mobs::Species::Wither => {
                    sunrise_sim::mobs::wither::client_tick(m, &base, |id| {
                        wither_targets
                            .iter()
                            .find(|t| t.0 == id)
                            .map(|t| (t.1, t.2))
                    });
                }
                // Hoglin and piglin `isConverting` outside the Nether.
                sunrise_sim::mobs::Species::Hoglin
                | sunrise_sim::mobs::Species::Piglin
                | sunrise_sim::mobs::Species::PiglinBrute => {
                    sunrise_sim::mobs::piglin::client_converting(m, synced, nether);
                }
                sunrise_sim::mobs::Species::Panda => {
                    sunrise_sim::mobs::panda::client_tick(m, &mut base, thundering);
                }
                // Shulker.tick's onPeekAmountChange: the lid moves this
                // client's player, whose movement is its own.
                sunrise_sim::mobs::Species::Shulker => {
                    sunrise_sim::mobs::shulker::client_push(m, &base, &mut mob_fx);
                }
                _ => {}
            }
            let section_id = id;
            let section_to = base.position();
            let sleeping_player = player && m.extra.ints[1] != 0;
            let head_yaw = m.head_yaw;
            let is_shulker = m.species() == sunrise_sim::mobs::Species::Shulker;
            {
                let mut edit = self.client.replica_store.edit();
                edit.set_position(ClientOccupant(key), base.position());
                if let Some((mut live, _)) = edit.turn_view(key) {
                    live.set_velocity(base.velocity);
                    live.set_rotation(base.yaw, base.pitch);
                    *live.tick_count_mut() = base.tick_count;
                }
            }
            if let Some(pose) = self.client.replicas.live_pose_mut(key) {
                pose.head_yaw = head_yaw;
                if sleeping_player {
                    pose.old_pos = section_to;
                    pose.old_pitch = 0.0;
                }
            }
            // The committed body is where the index finds it before any hook reads it; the
            // section events stay at their own turn below.
            self.pick_section_move(section_id, section_to.components());
            // `refreshDimensions` from its tick: a `minecraft:scale` the server sent since
            // (`LivingEntity.refreshDirtyAttributes`), a shulker's lid (`onPeekAmountChange`).
            self.native_client_copy_size(lp, section_id, None);
            if is_shulker {
                self.refresh_client_replica_bounds(lp, key);
            }
            if let Some(player) = player_ref {
                self.native_player_tick_post(lp, mod_api::__private::PlayerTickPostCall { player });
            }
            if section_from != section_to {
                self.remote_entity_section_step(lp, section_id, section_from, section_to);
            }
            // Its own Post, right after its turn.
            if let Some(kind) = &kind
                && round.post()
            {
                self.native_tick_post_one(lp, &round, id, kind.id());
            }
        }
        // ExperienceOrb.tick runs on a client too (all but the merges and the
        // push out of a block, which are the server's): gravity, buoyancy,
        // collisions and the pull of the nearest player between the server's
        // updates; the server removes it on pickup.
        let (world, facts, collision) = (
            &lp.common.lv.world,
            self.common.res.facts(),
            self.common.collision,
        );
        let border = Some(lp.common.lv.border.geometry());
        let mut lava_random = None;
        let mut next_float = || {
            lava_random
                .get_or_insert_with(random_source::entity)
                .next_float()
        };
        if running {
            let side_server = self.client_side_meta(&lp.common, &lp.pl);
            let dim = lp.common.lv.dim();
            let orb_keys: Vec<EntityKey> = lp
                .common
                .lv
                .bodies
                .orbs
                .iter()
                .map(|(key, _)| key)
                .collect();
            let mut retired = Vec::new();
            for key in orb_keys {
                let Some(wire) = self.client.replicas.wire_of_key(key) else {
                    continue;
                };
                let wire_id = wire.get();
                let Some(orb_base) = self.replica_base(key) else {
                    continue;
                };
                let mut pos = orb_base.position();
                let mut vel = orb_base.velocity;
                let mut fall = orb_base.fall_distance;
                let mut fire = orb_base.fire_ticks;
                let mut ticks = orb_base.tick_count;
                let Some(o) = lp.common.lv.bodies.orbs.get_mut(key) else {
                    continue;
                };
                let sections = self.client.client_pick.sections.get_mut();
                let distance = |feet: &[f64; 3]| -> f64 {
                    (feet[0] - pos.x).powi(2)
                        + (feet[1] - pos.y).powi(2)
                        + (feet[2] - pos.z).powi(2)
                };
                let first_tick = std::mem::take(&mut o.first_tick);
                let target = if first_tick {
                    None
                } else {
                    let held = o
                        .following
                        .and_then(|id| followed.iter().find(|c| c.0 == id))
                        .filter(|c| distance(&c.1) <= 64.0);
                    let chosen = held.or_else(|| {
                        followed
                            .iter()
                            .filter(|c| distance(&c.1) < 64.0)
                            .min_by(|a, b| distance(&a.1).total_cmp(&distance(&b.1)))
                    });
                    o.following = chosen.map(|c| c.0);
                    chosen.map(|c| c.2)
                };
                // Entity.commonTick: setOldPosAndRot, then the interpolation step toward the server's position.
                let old = pos;
                if let Some(at) = self
                    .client
                    .replicas
                    .live_pose_mut(key)
                    .and_then(|pose| pose.linear.as_mut())
                    .and_then(|l| {
                        l.step(
                            sunrise_world::stepped_interpolation::PosRot {
                                position: pos.components(),
                                yaw: 0.0,
                                pitch: 0.0,
                            },
                            |_| true,
                        )
                    })
                {
                    pos = Vec3::new(at.position[0], at.position[1], at.position[2]);
                    sections.move_id(wire_id, pos.components());
                }
                let before = pos;
                let side = client_game_side!(lp; self, side_server; dim);
                // ExperienceOrb.tick: a client's first tick only clears `firstTick`; `commonTick`'s count still runs.
                let kept = if first_tick {
                    ticks += 1;
                    true
                } else {
                    o.tick(
                        sunrise_sim::entities::OrbBase {
                            id: wire_id,
                            pos: &mut pos,
                            vel: &mut vel,
                            fall_distance: &mut fall,
                            fire_ticks: &mut fire,
                            tick_count: &mut ticks,
                        },
                        world,
                        facts,
                        collision,
                        target,
                        false,
                        &mut next_float,
                        border,
                        &self.common.res.motion().fluids,
                        &self.common.loop_context,
                        Some(&self.common.res.motion().blocks),
                        &side,
                        &mut |_, _| {},
                    )
                };
                // `tick` set `previous` to the stepped position: keep the pre-step one, as `xo` is in vanilla.
                o.previous = old;
                {
                    let mut edit = self.client.replica_store.edit();
                    edit.set_position(ClientOccupant(key), pos);
                    if let Some((mut live, _)) = edit.turn_view(key) {
                        live.set_velocity(vel);
                        live.set_fall_distance(fall);
                        live.set_fire_ticks(fire);
                        *live.tick_count_mut() = ticks;
                    }
                }
                // AbstractInterpolationHandler.applyPredictedMovement: the orb's own move carries the target along while the box at the moved target is free.
                if !first_tick
                    && let Some(l) = self
                        .client
                        .replicas
                        .live_pose_mut(key)
                        .and_then(|pose| pose.linear.as_mut())
                        .filter(|l| l.active())
                {
                    l.apply_predicted_movement(
                        [pos.x - before.x, pos.y - before.y, pos.z - before.z],
                        |to| {
                            let mut scene = sunrise_level::collisions::SceneCollisions {
                                world,
                                binding: collision,
                                subject: None,
                            };
                            sunrise_level::collisions::no_collision_empty(
                                &mut scene,
                                o.bounds_at(Vec3::new(to[0], to[1], to[2])),
                            )
                        },
                    );
                }
                if kept {
                    sections.move_id(wire_id, pos.components());
                } else {
                    sections.remove(wire_id);
                    retired.push(wire);
                }
            }
            for wire in retired {
                self.retire_replica(lp, wire.get() as i32);
            }
        }
        // ItemEntity.tick runs on a client too; ordinary removal stays server-authoritative.
        let mut entered = Vec::new();
        if running {
            entity_section_steps::tick_items(lp, self, &mut entered);
        }
        // Entity.doWaterSplashEffect on this window: Level.addParticle draws
        // the bubbles and splashes. ClientLevel.playSeededSound drops
        // Entity.playSound, so the sound stays the server's.
        for splash in entered {
            self.apply_item_splash(splash);
        }
        let _ = self.handle_mob_events_reusable(lp, &mut mob_fx);
        if let Some(r) = self.client.remote.as_mut() {
            r.tick_fluids = fluids;
            r.tick_rain = rain;
            r.tick_standings = standings;
            r.tick_water_fx = mob_fx;
        }
        for (item, ticks, at, eye, pitch, yaw) in using {
            self.remote_player_eating(lp, &item, ticks, at, eye, pitch, yaw);
        }
        // ClientLevel.tick: the sky flash fades in a frozen level too.
        self.common.flash = self.common.flash.saturating_sub(1);
        // A shulker's lid in mob_fx can move an observing boat and shift its interpolation target, so lend targets only after that push.
        if self.client.remote.is_none() {
            return;
        }
        if running {
            self.guardian_bubbles(lp);
            // The dragon: LivingEntity's interpolation, inside its aiStep.
            self.tick_remote_dragon(lp);
            // LivingEntity.aiStep: the dragon's head interpolation, which the camera and its model read.
            for (key, d) in lp.common.lv.bodies.dragons.iter_mut() {
                if let Some(pose) = self.client.replicas.live_pose_mut(key)
                    && let Some(head) = pose.head_step.as_mut()
                {
                    let next = head.step(pose.head_yaw);
                    pose.head_yaw = next;
                    d.head_yaw = next;
                }
            }
            // A mod's general rows: the non-living interpolation, and no mod code.
            self.tick_remote_general_rows();
        }
        // TickRateManager.isEntityFrozen: in a frozen level only a body carrying a player ticks (`ClientLevel.tickNonPassenger`), its cart lava check included.
        let ticks_now =
            |key: EntityKey| running || frozen_ticking.iter().any(|&(ticking, _)| ticking == key);
        if !running && frozen_ticking.is_empty() {
            return;
        }
        self.tick_remote_armor_stands(lp, ticks_now);
        let cart_keys: Vec<EntityKey> = lp
            .common
            .lv
            .bodies
            .carts
            .iter()
            .map(|(key, _)| key)
            .filter(|&key| ticks_now(key))
            .collect();
        // LOOKUP
        let mut stepped_carts: sunrise_level::fast_hash::FxHashSet<EntityKey> =
            sunrise_level::fast_hash::FxHashSet::default();
        for key in cart_keys {
            let Some(base) = self.replica_base(key) else {
                continue;
            };
            let Some(l) = self.client.replicas.cart_lerp_mut(key) else {
                continue;
            };
            if let Some((pos, vel, yaw, pitch)) =
                l.tick_pose(base.position(), base.velocity, base.yaw, base.pitch)
            {
                let mut edit = self.client.replica_store.edit();
                edit.set_position(ClientOccupant(key), pos);
                if let Some((mut live, _)) = edit.turn_view(key) {
                    live.set_velocity(vel);
                    live.set_rotation(yaw, pitch);
                }
                stepped_carts.insert(key);
            }
        }
        let active_lerp_keys: Vec<(i32, EntityKey)> = self
            .client
            .replicas
            .iter_live_poses()
            .filter_map(|(key, pose)| {
                pose.linear.filter(|l| l.active())?;
                if self.client.display_render.0.contains(key) {
                    return None;
                }
                let wire = self.client.replicas.wire_of_key(key)?;
                Some((wire.get() as i32, key))
            })
            .collect();
        type TakenLinear = (
            EntityKey,
            sunrise_world::linear_interpolation::LinearInterpolation,
            f32,
            f32,
        );
        // LOOKUP
        let mut lerps: sunrise_level::fast_hash::FxHashMap<i32, TakenLinear> =
            sunrise_level::fast_hash::FxHashMap::default();
        for (wire_id, key) in active_lerp_keys {
            let Some(l) = self
                .client
                .replicas
                .live_pose_mut(key)
                .and_then(|pose| pose.linear.take())
            else {
                continue;
            };
            let (yaw, pitch) = self
                .replica_base(key)
                .map_or((0.0, 0.0), |base| (base.yaw, base.pitch));
            lerps.insert(wire_id, (key, l, yaw, pitch));
        }
        // Boat yaw eases toward the server's over the same steps as its position, read before `step` counts one off.
        let turns: sunrise_level::fast_hash::FxHashMap<i32, (f32, f32, u32)> = lerps // LOOKUP
            .iter()
            .filter_map(|(&id, (_, l, _, _))| {
                l.target()
                    .map(|t| (id, (t.yaw, l.last().yaw, l.remaining())))
            })
            .collect();
        // Boats, minecarts, projectiles and the rest ease toward the server's position over three ticks.
        let mut step = |id: u32, at: Vec3| match lerps.get_mut(&(id as i32)) {
            Some((_, l, yaw, pitch)) => l
                .step(
                    sunrise_world::stepped_interpolation::PosRot {
                        position: at.components(),
                        yaw: *yaw,
                        pitch: *pitch,
                    },
                    |_| true,
                )
                .map_or(at, |next| {
                    Vec3::new(next.position[0], next.position[1], next.position[2])
                }),
            None => at,
        };
        self.tick_remote_objects(
            lp,
            &mut step,
            |id, yaw| {
                turns
                    .get(&(id as i32))
                    .map_or(yaw, |&(target_yaw, last_yaw, remaining)| {
                        let adjusted = target_yaw + (yaw - last_yaw);
                        let alpha = 1.0 / f64::from(remaining);
                        (sunrise_core::mth::rot_lerp_f64(alpha, f64::from(yaw), f64::from(adjusted))
                            as f32)
                            % 360.0
                    })
            },
            |key, _| stepped_carts.contains(&key),
            ticks_now,
        );
        if running {
            self.tick_remote_projectiles(lp, &mut step);
        }
        // ORDER-FREE: inserts into disjoint EntityKey slots in ReplicaRegistry.
        for (key, l, _, _) in lerps.into_values() {
            if let Some(pose) = self.client.replicas.live_pose_mut(key)
                && pose.linear.is_none()
            {
                pose.linear = Some(l);
            }
        }
        if running {
            // LightningBolt.tick on a client.
            self.client_tick_bolts(lp);
        }
    }
    /// SteppedInterpolationHandler's step, as the mobs', `LivingEntity.baseTick`'s
    /// tickEffects, and the pick index's move.
    fn tick_remote_armor_stands(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        ticks: impl Fn(EntityKey) -> bool,
    ) {
        let keys: Vec<EntityKey> = lp
            .common
            .lv
            .bodies
            .armor_stands
            .iter()
            .map(|(key, _)| key)
            .collect();
        for key in keys {
            if !ticks(key) {
                continue;
            }
            let Some(wire) = self.client.replicas.wire_of_key(key) else {
                continue;
            };
            let step = self
                .client
                .replicas
                .live_pose_mut(key)
                .and_then(|p| p.stepped.as_mut())
                .and_then(|s| s.interpolate());
            let Some(base) = self.replica_base(key) else {
                continue;
            };
            let Some(a) = lp.common.lv.bodies.armor_stands.get_mut(key) else {
                continue;
            };
            let (mut pos, mut yaw, mut pitch) = (base.position(), base.yaw, base.pitch);
            let stepped = step.is_some();
            a.interpolate(
                &mut pos,
                &mut yaw,
                &mut pitch,
                step.map(|at| {
                    let p = at.position;
                    (Vec3::new(p[0], p[1], p[2]), at.yaw, at.pitch)
                }),
            );
            if stepped {
                let mut edit = self.client.replica_store.edit();
                edit.set_position(ClientOccupant(key), pos);
                if let Some((mut live, _)) = edit.turn_view(key) {
                    live.set_rotation(yaw, pitch);
                }
            }
            if let Some(pose) = self.client.replicas.live_pose_mut(key)
                && let Some(head) = pose.head_step.as_mut()
            {
                pose.head_yaw = head.step(pose.head_yaw);
            }
            // LivingEntity.baseTick's tickEffects.
            super::super::potions::client_tick_effects(
                &mut a.client_effects,
                &mut a.darkness_blend,
            );
            if let Some(base) = self.replica_base(key) {
                self.client
                    .client_pick
                    .sections
                    .get_mut()
                    .move_id(wire.get(), base.position().components());
            }
        }
    }
    /// `GuardianRenderer.getEntityToLookAt`: a guardian's eye follows its
    /// synched attack target, else the camera.
    pub(in crate::game::client_side) fn tick_remote_guardian_eyes(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        running: bool,
    ) {
        use sunrise_sim::mobs::{Species, Who, guardian};
        if !running {
            return;
        }
        let camera = self.camera_eye_position(lp);
        let mut looks = std::mem::take(&mut self.client.guardian_look_scratch);
        looks.clear();
        looks.extend(
            lp.common
                .lv
                .bodies
                .mobs
                .iter()
                .filter(|(key, m)| {
                    matches!(m.species(), Species::Guardian | Species::ElderGuardian)
                        && mob_synced_ref(&self.client.replica_store, *key)
                            .is_some_and(|synced| synced.alive())
                })
                .filter_map(|(key, m)| {
                    let look = match m.ai.target.filter(|_| m.extra.flag) {
                        Some(Who::Mob(id)) => {
                            let target = self.client.replicas.key_by_wire_i32(id as i32)?;
                            let t = lp.common.lv.bodies.mobs.get(target)?;
                            let base = self.replica_base(target)?;
                            Some([base.position().x, t.eye_y(&base), base.position().z])
                        }
                        _ => camera,
                    };
                    look.map(|look| (key, look))
                }),
        );
        for &(key, look) in &looks {
            if let Some(base) = self.replica_base(key)
                && let Some(m) = lp.common.lv.bodies.mobs.get_mut(key)
            {
                guardian::look_at(m, &base, look);
            }
        }
        self.client.guardian_look_scratch = looks;
    }
    /// The local player's visit in `ClientLevel.tickEntities`: `EntityTickEvent.Pre`,
    /// `LocalPlayer.tick` (once loaded), then `.Post`. The input `sendChanges` sends after the
    /// block entities ticked, if it runs.
    pub fn tick_remote_own_player(
        &mut self,
        lp: &mut crate::game::ClientTurn,
    ) -> Result<Option<u8>> {
        use sunrise_gameplay_common::game::native_ticks::{PLAYER, TickRound};
        // ClientLevel.tickEntities skips a removed entity. Keep the last player state
        // for LevelExtractor.extractPlayerState, which still sees it on the death screen.
        if self.local_player_removed_by_death() {
            return Ok(None);
        }
        // Starling: a long wait for the chunk under the player is logged (it cannot move).
        if let Some(player) = lp.common.pl.player.as_ref() {
            let (cx, cz) = (
                (player.position.x.floor() as i32) >> 4,
                (player.position.z.floor() as i32) >> 4,
            );
            let lit = self.client.streaming.is_lit(cx, cz);
            let chunks = lp.common.lv.world.chunks.len();
            if let Some(r) = self.client.remote.as_mut() {
                let skipped = r.decode_errors;
                r.starling.waited_for_chunk(lit, (cx, cz), chunks, skipped);
            }
        }
        // LocalPlayer.tick and sendChanges run once the client has loaded (hasClientLoaded),
        // wherever the player is: a chunk that hasn't come yet has no blocks here, as vanilla's
        // empty chunk has none, so the player falls through it until the chunk comes.
        let loaded = lp.common.pl.player.is_some()
            && self.client.remote.as_ref().is_some_and(|r| r.loaded_sent);
        // The entities that tick before the player pushed it before its turn began, so
        // before its Pre.
        if loaded {
            let pushed = self.remote_pushes(lp, true);
            self.apply_remote_push(lp, pushed);
        }
        // NeoForge's ClientLevel.tickNonPassenger: Pre, then unless it was canceled
        // Entity.commonTick, LocalPlayer.tick and Post. A passenger's tickPassenger runs
        // commonTick first and tells Pre inside Entity.rideTick, so it counts whatever Pre
        // answers. The admitted player is told and counted whether it has its body yet, has
        // loaded, sleeps or rides.
        let own = self
            .client
            .remote
            .as_ref()
            .filter(|r| r.has_logical_player)
            .map(|r| r.entity_id as u32);
        let mut round = TickRound::with_told(self.native_tick_told());
        let ticks = own.is_none_or(|id| {
            let passenger = self.remote_riding();
            if passenger {
                self.count_own_tick();
            }
            let ticks = self.native_tick_pre_one(lp, &mut round, id, PLAYER);
            if ticks && !passenger {
                self.count_own_tick();
            }
            ticks
        });
        let result = if ticks && loaded {
            self.client.drop_spam_throttler.tick();
            let entity_collisions = self.entity_collisions(lp, Mover::Player);
            let sprint_window = self.client.settings.sprint_window;
            // PlayerTickEvent.Pre and Post bracket Player.tick, inside the entity's turn.
            let player = (mod_api::__private::listened(mod_api::HookId::PlayerTickPre)
                || mod_api::__private::listened(mod_api::HookId::PlayerTickPost))
            .then(|| self.local_player())
            .flatten();
            // The flag a glide starts from is the one before the hook, so a listener that
            // starts the glide from `player_tick_pre` is reported as this tick's start.
            let fall_flying_before_hooks =
                lp.common.pl.player.as_ref().is_some_and(|p| p.fall_flying);
            if let Some(player) = player {
                self.native_player_tick_pre(lp, mod_api::__private::PlayerTickPreCall { player });
            }
            self.native_local_player_fit_sizes(lp);
            let result = self.tick_local_player(
                lp,
                entity_collisions,
                sprint_window,
                Some(fall_flying_before_hooks),
            );
            self.mirror_local_player_pose(lp);
            // `EntityEvent.Size` for the pose the tick set.
            self.native_local_player_size(lp);
            if let Some(player) = player {
                self.native_player_tick_post(lp, mod_api::__private::PlayerTickPostCall { player });
            }
            result
        } else {
            Ok(None)
        };
        if ticks && let Some(id) = own {
            self.native_tick_post_one(lp, &round, id, PLAYER);
        }
        // The entities added after the player tick after it, so after Post: `Entity.push`
        // adds each to the player's deltaMovement during their tick, from where they and
        // the player ended it. A velocity or teleport the server sends before the next
        // tick replaces that deltaMovement, push included
        // (`ClientPacketListener.handleSetEntityMotion`, `handleMovePlayer`), so the push
        // lands on the velocity now, not on the next move.
        if loaded {
            let after = self.remote_pushes(lp, false);
            self.apply_remote_push(lp, after);
        }
        result
    }
    /// Writes the local player's position, look, head yaw, velocity and pose into its replica row.
    pub(in crate::game) fn mirror_local_player_pose(&mut self, lp: &crate::game::ClientTurn) {
        let Some((local, _)) = self.client.replicas.local() else {
            return;
        };
        let Some(player) = lp.common.pl.player.as_ref() else {
            return;
        };
        if let Some(pose) = self.client.replicas.live_pose_mut(local) {
            pose.head_yaw = player.head_yaw;
        }
        let mut edit = self.client.replica_store.edit();
        edit.set_position(ClientOccupant(local), player.position);
        if let Some((mut turn, _)) = edit.turn_view(local) {
            turn.set_rotation(lp.common.pl.yaw, lp.common.pl.pitch);
            turn.set_velocity(player.velocity);
        }
        if let Some(mut synced) = edit.synced(ClientOccupant(local))
            && let Some(mut view) = synced.view::<EntityC>()
        {
            view.set(EntityC::DATA_POSE, SlotPose(player.pose.id()));
        }
    }
    /// `Entity.commonTick`'s tickCount for the local player.
    fn count_own_tick(&mut self) {
        if let Some((local, _)) = self.client.replicas.local()
            && let Some(pose) = self.client.replicas.live_pose_mut(local)
        {
            pose.tick_count = pose.tick_count.wrapping_add(1);
        }
        if let Some(r) = self.client.remote.as_mut() {
            r.own_tick_count = r.own_tick_count.wrapping_add(1);
        }
    }
    pub fn tick_remote_player(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        running: bool,
        hold: bool,
    ) -> Result<()> {
        // Inventory.tick's ItemStack.inventoryTick: the pop time runs down.
        if !hold {
            for pop in &mut self.client.hotbar_pop {
                *pop = pop.saturating_sub(1);
            }
        }
        // ClientLevel.tick: the border's size change, while the level runs.
        if running && let Err(error) = lp.common.lv.border.tick() {
            log::warn!("client world border tick refused: {error}");
        }
        self.common.player_border(&mut lp.common);
        self.tick_remote_entities(lp, running);
        self.tick_random_textures(lp);
        // Breeze.tick's block dust: drawn by each client for the breezes it sees.
        if running {
            self.tick_breeze_effects(lp);
            self.tick_sniffer_client(lp);
            self.update_song_volumes(lp);
        }
        self.tick_remote_guardian_eyes(lp, running);
        self.tick_hand(lp);
        if running {
            self.prepare_particle_sources(lp);
        } else if self.common.clock.still() {
            self.settle_rain_fog(lp);
        }
        self.tick_frame_visuals(running);
        // Under `SUNRISE_STILL` they wait for the world too: endermen's and blazes' particles
        // draw on the particles' random, and effects count down, on every tick a frozen
        // client runs, as many as the run took to get there.
        if !hold {
            self.tick_client_ambient(lp);
            self.tick_client_effects(lp);
        }
        // Gui.tick: the titles, the action bar and the held item's name.
        if !hold {
            self.tick_hud(lp);
        } else {
            // Only its countdowns wait: lying down still opens the bed's chat, waking closes it.
            self.tick_in_bed_chat(lp);
        }
        self.tick_subtitles();
        self.tick_client_load(lp);
        // Minecraft.tick: Level.tickEntities (this player among them), then
        // Level.tickBlockEntities, then LocalPlayer.sendChanges. A piston's push
        // lands after the player's own move, and the packet carries what it left:
        // the position and the ground and collision flags `Entity.move(PISTON, ...)`
        // set. A frozen level ticks no block entities; a step advances the
        // moving pistons created by the block event once, rather than finishing
        // them during the frozen ticks between steps.
        let sent = self.tick_remote_own_player(lp);
        if running {
            self.tick_remote_block_entities(lp);
        }
        let input = sent?;
        // Like the block-entity push above, collider displacement belongs in this tick's
        // LocalPlayer.sendChanges, before the client closes the tick on the wire.
        let start = sunrise_world::moving_colliders::Scope::placed();
        self.carry_pass(lp, &start);
        self.mirror_local_player_pose(lp);
        self.observe_carry_age(lp, &start);
        if let Some(input) = input {
            self.remote_send_state(lp, input);
        }
        Ok(())
    }
}

use sunrise_gameplay_common::game::GameGameExt1 as _;

use sunrise_gameplay_common::game::block_props::BlockPropsGameExt1 as _;

use sunrise_gameplay_common::game::collision_source::CollisionSourceGameExt1 as _;

use sunrise_gameplay_common::game::creatures::ModGameExt1 as _;

use sunrise_gameplay_common::game::entity_sections::player::PlayerGameExt1 as _;

use sunrise_gameplay_common::game::game_mode_common::GameModeCommonGameExt1 as _;

use sunrise_gameplay_common::game::held_items::HeldItemsGameExt1 as _;

use sunrise_gameplay_common::game::native_hooks::can_start_swimming::GameHooks as _;

use sunrise_gameplay_common::game::native_ticks::NativeTicksGameExt1 as _;

use sunrise_gameplay_common::game::piston_push::PistonPushGameExt1 as _;

use sunrise_gameplay_common::game::piston_push::carrying::CarryingGameExt1 as _;

use sunrise_gameplay_common::game::player_identity::PlayerIdentityGameExt1 as _;

use crate::game::client_side::remote_client::minecarts::CartLerpClientExt as _;

use sunrise_gameplay_common::game::native_hooks::can_start_swimming::SprintGameExt as _;

#[cfg(all(test, feature = "client"))]
#[path = "mob_fluid_flags_tests.rs"]
mod mob_fluid_flags_tests;

#[cfg(all(test, feature = "client"))]
#[path = "mob_block_contact_tests.rs"]
mod mob_block_contact_tests;

#[cfg(all(test, feature = "client"))]
mod previous_tests {
    use crate::game::client_side::native_client_session::tests::logged_client;
    use crate::game::client_side::native_entity_refs::tests::with_client_game;
    use crate::game::{ClientGame, ClientTurn};
    use sunrise_core::geometry::Vec3;
    use sunrise_level::chunk::Chunk;
    use sunrise_protocol::packets::play::{self, Clientbound as C};
    use sunrise_sim::mobs::OldLiving;
    use sunrise_sim::store::base::RemovalReason;
    use sunrise_sim::store::key::EntityKey;
    use sunrise_sim::store::occupant::ClientOccupant;

    pub(super) fn add_entity(
        game: &mut ClientGame<'_>,
        lp: &mut ClientTurn,
        id: i32,
        kind: &str,
    ) -> EntityKey {
        let uuid = 0x5a17_0000 + id as u128;
        if kind == "minecraft:player" {
            game.handle_packet(
                lp,
                C::PlayerInfoUpdate(play::PlayerInfoUpdate {
                    actions: 1,
                    entries: vec![play::PlayerInfo {
                        uuid,
                        name: Some("RemotePlayer".to_owned()),
                        ..play::PlayerInfo::default()
                    }],
                }),
            )
            .unwrap();
        }
        let kind = game
            .client
            .remote
            .as_ref()
            .unwrap()
            .builtin
            .get("minecraft:entity_type")
            .unwrap()
            .id(kind)
            .unwrap();
        game.handle_packet(
            lp,
            C::AddEntity(play::AddEntity {
                id,
                uuid,
                kind,
                position: [2.5, 64.0, 2.5],
                velocity: [0.0; 3],
                pitch: 0,
                yaw: 0,
                head_yaw: 0,
                data: 0,
            }),
        )
        .unwrap();
        game.client
            .replicas
            .key_by_wire_i32(id)
            .expect("the spawned replica")
    }

    pub(super) fn move_to(game: &mut ClientGame<'_>, key: EntityKey, at: Vec3) {
        let mut edit = game.client.replica_store.edit();
        let _ = edit.set_position(ClientOccupant(key), at);
        edit.flush();
    }

    fn previous(game: &ClientGame<'_>, key: EntityKey) -> Vec3 {
        game.client
            .replicas
            .old_living(key)
            .expect("the live pose")
            .pos
    }

    fn step(i: u32) -> Vec3 {
        Vec3::new(3.0 + 0.25 * f64::from(i), 64.0, 2.5)
    }

    /// A remote mob and a remote player each carry their live pose's old position to where their tick began, every tick.
    #[test]
    #[ignore = "daily"]
    fn a_remote_mob_and_player_advance_their_previous_position_every_tick() {
        mod_platform::testing::with_mods(Default::default(), || {
            with_client_game(|game| {
                game.with_here(|game, lp| {
                    let _server = logged_client(game, lp);
                    game.client
                        .streaming
                        .insert_remote(&mut lp.common.lv.world, Chunk::empty(0, 0));
                    let mob = add_entity(game, lp, 501, "minecraft:zombie");
                    let player = add_entity(game, lp, 502, "minecraft:player");
                    for i in 0..4 {
                        for key in [mob, player] {
                            move_to(game, key, step(i));
                        }
                        game.tick_remote_entities(lp, true);
                        for key in [mob, player] {
                            assert_eq!(previous(game, key), step(i), "tick {i}");
                        }
                    }
                })
            });
        });
    }

    /// A mob riding a moving horse carries its live pose's old position along with the seat it left, every tick.
    #[test]
    #[ignore = "daily"]
    fn a_mounted_mob_advances_its_previous_position_every_tick() {
        mod_platform::testing::with_mods(Default::default(), || {
            with_client_game(|game| {
                game.with_here(|game, lp| {
                    let _server = logged_client(game, lp);
                    game.client
                        .streaming
                        .insert_remote(&mut lp.common.lv.world, Chunk::empty(0, 0));
                    let horse = add_entity(game, lp, 511, "minecraft:horse");
                    let rider = add_entity(game, lp, 512, "minecraft:zombie");
                    game.remote_set_passengers(lp, 511, vec![512]);
                    let mut last = None;
                    for i in 0..4 {
                        move_to(game, horse, step(i));
                        game.tick_remote_entities(lp, true);
                        game.client_position_riders(lp);
                        let now = previous(game, rider);
                        if let Some(before) = last {
                            assert_eq!(now.x - before, 0.25, "tick {i}");
                        }
                        last = Some(now.x);
                    }
                })
            });
        });
    }

    fn turn(game: &mut ClientGame<'_>, lp: &mut ClientTurn, key: EntityKey, i: u32) {
        let yaw = 10.0 * i as f32;
        let mut edit = game.client.replica_store.edit();
        if let Some((mut live, _)) = edit.turn_view(key) {
            live.set_rotation(yaw, 5.0 + i as f32);
        }
        edit.flush();
        let m = lp.common.lv.bodies.mobs.get_mut(key).expect("the mob body");
        (m.head_yaw, m.body_yaw) = (yaw + 20.0, yaw - 15.0);
    }

    fn current(game: &ClientGame<'_>, lp: &ClientTurn, key: EntityKey) -> OldLiving {
        let base = game.replica_base(key).expect("the replica base");
        let m = lp.common.lv.bodies.mobs.get(key).expect("the mob body");
        OldLiving {
            pos: base.position(),
            yaw: base.yaw,
            pitch: base.pitch,
            head_yaw: m.head_yaw,
            body_yaw: m.body_yaw,
        }
    }

    fn pose_of(game: &ClientGame<'_>, key: EntityKey) -> (OldLiving, i32, u32) {
        let pose = game.client.replicas.live_pose(key).expect("the live pose");
        let ticks = game.replica_base(key).expect("the replica base").tick_count;
        (pose.old_living(), pose.tick_count, ticks)
    }

    /// A zombie riding a cart that plays a lerp step draws its model at the cart's curved `passengerOffset`, the same one its shadow and flames take; a burning cart past its render distance submits nothing, as its model does not.
    #[test]
    #[ignore = "daily"]
    fn a_cart_passengers_model_shadow_and_flames_share_one_offset_and_distance_gate() {
        use crate::game::client_side::entity_culling::living_render_edge;
        use crate::game::client_side::minecarts_client::CART_EDGE;
        use crate::game::client_side::remote_client::minecarts::CartLerpClientExt as _;
        use sunrise_gameplay_common::game::remote::minecarts::{CartLerp, CartStep};
        mod_platform::testing::with_mods(Default::default(), || {
            with_client_game(|game| {
                game.with_here(|game, lp| {
                    let _server = logged_client(game, lp);
                    game.client
                        .streaming
                        .insert_remote(&mut lp.common.lv.world, Chunk::empty(0, 0));
                    let cart = add_entity(game, lp, 531, "minecraft:minecart");
                    let rider = add_entity(game, lp, 532, "minecraft:zombie");
                    game.remote_set_passengers(lp, 531, vec![532]);
                    let start = game.replica_base(cart).unwrap().position();
                    let mut lerp = CartLerp::new();
                    // Round a corner: a short step east, then a long one south.
                    for (position, weight) in [
                        (Vec3::new(3.5, 64.0, 2.5), 0.5),
                        (Vec3::new(3.5, 64.0, 5.5), 2.5),
                    ] {
                        lerp.pending.push(CartStep {
                            position,
                            movement: Vec3::ZERO,
                            yaw: 0.0,
                            pitch: 0.0,
                            weight,
                        });
                    }
                    let (pos, _, _, _) = lerp
                        .tick_pose(start, Vec3::ZERO, 0.0, 0.0)
                        .expect("a queued step plays");
                    move_to(game, cart, pos);
                    game.client.replicas.set_cart_lerp(cart, lerp);
                    game.client.mob_offsets.get_mut().clear();
                    let alpha = 0.5;
                    let curve = game
                        .cart_render_offset(cart, alpha)
                        .expect("a lerping cart");
                    // At half the tick the cart sits on the corner (3.5, 64, 2.5), while its straight interpolation is at (3, 64, 2.8).
                    assert_eq!((curve.x, curve.y), (0.5, 0.0));
                    assert!((curve.z + 0.3).abs() < 1e-6, "{curve:?}");
                    let base = game.replica_base(rider).unwrap();
                    let m = lp.common.lv.bodies.mobs.get(rider).unwrap();
                    // The model's origin (`RenderDataSource::render_offset`) and the effects read one value.
                    let model = game.mob_render_offset(m, &base, alpha as f32);
                    assert_eq!(Vec3::new(model.x, model.y, model.z), curve);
                    assert_eq!(game.mob_offset(m, &base, alpha), curve);
                    let edge = living_render_edge(m);
                    let camera = glam::DVec3::new(2.5, 65.0, 2.5);
                    let scale = game.view_scale();
                    let wire = game.client.replicas.wire_of_key(cart).unwrap().get();
                    let near = game.replica_base(cart).unwrap().position();
                    assert!(game.within_render_distance(wire, near, CART_EDGE, scale, camera));
                    let far = Vec3::new(2.5 + CART_EDGE * 64.0 * scale + 1.0, 65.0, 2.5);
                    assert!(!game.within_render_distance(wire, far, CART_EDGE, scale, camera));
                    let rider_wire = game.client.replicas.wire_of_key(rider).unwrap().get();
                    assert!(game.within_render_distance(rider_wire, near, edge, scale, camera));
                })
            });
        });
    }

    /// Under `/tick freeze` a cart carrying a player still ticks (`TickRateManager.isEntityFrozen`): in lava it ignites and its synced `TicksFrozen` drops to 0; an empty cart in the same lava stays frozen and unlit.
    #[test]
    #[ignore = "daily"]
    fn a_player_ridden_cart_ignites_in_lava_during_tick_freeze() {
        use sunrise_sim::store::classes_generated::EntityC;
        mod_platform::testing::with_mods(Default::default(), || {
            with_client_game(|game| {
                game.with_here(|game, lp| {
                    let _server = logged_client(game, lp);
                    game.client
                        .streaming
                        .insert_remote(&mut lp.common.lv.world, Chunk::empty(0, 0));
                    let lava = game
                        .pack
                        .assets
                        .registry
                        .default_state("minecraft:lava")
                        .unwrap();
                    lp.common.lv.world.set(2, 64, 2, lava).unwrap();
                    let ridden = add_entity(game, lp, 541, "minecraft:minecart");
                    let _player = add_entity(game, lp, 542, "minecraft:player");
                    game.remote_set_passengers(lp, 541, vec![542]);
                    let empty = add_entity(game, lp, 543, "minecraft:minecart");
                    for key in [ridden, empty] {
                        let mut edit = game.client.replica_store.edit();
                        if let Some(mut synced) = edit.synced(ClientOccupant(key))
                            && let Some(mut view) = synced.view::<EntityC>()
                        {
                            let _ = view.set(EntityC::DATA_TICKS_FROZEN, 40);
                        }
                        edit.commit();
                    }
                    // `isInLava` is false on a cart's first tick, so the second one ignites.
                    for _ in 0..2 {
                        game.tick_remote_entities(lp, false);
                    }
                    let state = |game: &ClientGame<'_>, lp: &ClientTurn, key| {
                        let fire = lp.common.lv.bodies.carts.get(key).unwrap().fire_ticks;
                        let frost = game.replica_base(key).unwrap().synced().ticks_frozen;
                        (fire, frost)
                    };
                    assert_eq!(state(game, lp, ridden), (300, 0), "player-ridden");
                    assert_eq!(state(game, lp, empty), (0, 40), "frozen empty cart");
                })
            });
        });
    }

    /// Every skipped living turn snaps the exact live row's old pose to its current one without ageing it; a removed or replaced row takes no write.
    #[test]
    #[ignore = "daily"]
    fn skipped_pose_snap_matrix() {
        mod_platform::testing::with_mods(Default::default(), || {
            with_client_game(|game| {
                game.with_here(|game, lp| {
                    let _server = logged_client(game, lp);
                    game.client
                        .streaming
                        .insert_remote(&mut lp.common.lv.world, Chunk::empty(0, 0));
                    let root = add_entity(game, lp, 521, "minecraft:zombie");
                    let horse = add_entity(game, lp, 522, "minecraft:horse");
                    let rider = add_entity(game, lp, 523, "minecraft:zombie");
                    let player = add_entity(game, lp, 524, "minecraft:player");
                    game.remote_set_passengers(lp, 522, vec![523]);
                    for (i, key) in [root, rider].into_iter().enumerate() {
                        move_to(game, key, step(i as u32 + 1));
                        turn(game, lp, key, i as u32 + 1);
                        let (_, ages, ticks) = pose_of(game, key);
                        game.tick_remote_entities(lp, false);
                        let (old, ages_after, ticks_after) = pose_of(game, key);
                        assert_eq!(old, current(game, lp, key), "frozen skip {i}");
                        assert_eq!((ages_after, ticks_after), (ages, ticks), "frozen skip {i}");
                    }
                    move_to(game, root, step(5));
                    turn(game, lp, root, 5);
                    let (_, ages, ticks) = pose_of(game, root);
                    game.snap_skipped(lp, root, None);
                    assert_eq!(pose_of(game, root), (current(game, lp, root), ages, ticks));
                    let kept = game.client.replicas.live_pose(horse).unwrap().old_living();
                    let horse_body = lp.common.lv.bodies.mobs.remove(horse).unwrap();
                    move_to(game, horse, step(6));
                    game.snap_skipped(lp, horse, None);
                    let after = game.client.replicas.live_pose(horse).unwrap().old_living();
                    assert_eq!(after, kept, "removed during Pre");
                    lp.common.lv.bodies.mobs.insert(horse, horse_body);
                    let wire = game.client.replicas.wire_of_key(root).unwrap();
                    let client = &mut game.client;
                    client.replicas.retire_local(
                        &mut client.replica_store,
                        &mut client.endpoint_facts,
                        wire,
                        RemovalReason::Discarded,
                    );
                    let reused = add_entity(game, lp, 525, "minecraft:zombie");
                    let fresh = game.client.replicas.live_pose(reused).unwrap().old_living();
                    game.snap_skipped(lp, root, None);
                    assert_eq!(game.client.replicas.old_living(root), None);
                    assert_eq!(game.client.replicas.old_living(reused), Some(fresh));
                    lp.common.lv.bodies.mobs.get_mut(player).unwrap().extra.ints[1] = 1;
                    move_to(game, player, step(7));
                    turn(game, lp, player, 7);
                    game.tick_remote_entities(lp, true);
                    let pose = game.client.replicas.live_pose(player).unwrap();
                    let now = game.replica_base(player).unwrap().position();
                    assert_eq!((pose.old_pos, pose.old_pitch), (now, 0.0), "sleeper");
                })
            });
        });
    }
}
