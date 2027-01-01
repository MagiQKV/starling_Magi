//! The hub's half of a guest's crossing of a passage within its level (#3775,
//! docs/modding/src/how-to/passages.md): the move to where the client crossed from, checked
//! as any move; the position packet that accepts the crossing; and a refusal. The game finds
//! the passage, asks the mods and works out where the player comes out, in between.
use super::*;
use crate::store::{occupant::ServerOccupant, riding::RidingGraph};
use mod_api::PassageCrossRefusal as Refusal;
use sunrise_protocol::packets::configuration::CustomPayload;
use sunrise_protocol::passage_sync::{self, Message};

/// How far from the nearest point of the opening a crossing may start, in blocks: Immersive
/// Portals' `getDistanceToNearestPointInPortal` limit.
pub const REACH: u32 = 20;

/// The server's refusals as they travel: a refusal's code is its place here.
const REFUSALS: [Refusal; 12] = [
    Refusal::UnknownPassage,
    Refusal::Pending,
    Refusal::NotLoaded,
    Refusal::Dead,
    Refusal::Sleeping,
    Refusal::Riding,
    Refusal::MoveRefused,
    Refusal::TooFar { limit: REACH },
    Refusal::NearEndNotTracked,
    Refusal::FarEndNotTracked,
    Refusal::Vetoed,
    Refusal::FarLevel,
];

/// Where a crossing starts on the server: the client's `from` clamped as a move's position
/// is (`ServerGamePacketListenerImpl.clampHorizontal`, `clampVertical`).
pub fn crossing_source(from: [f64; 3]) -> [f64; 3] {
    [
        from[0].clamp(-3.0E7, 3.0E7),
        from[1].clamp(-2.0E7, 2.0E7),
        from[2].clamp(-3.0E7, 3.0E7),
    ]
}

/// The refusal's code on `sunrise:passage_sync`.
pub fn refusal_code(refusal: Refusal) -> u8 {
    REFUSALS.iter().position(|r| *r == refusal).unwrap_or(0) as u8
}

/// The refusal a code names; none for a code this build does not know.
pub fn refusal_named(code: u8) -> Option<Refusal> {
    REFUSALS.get(usize::from(code)).copied()
}

impl Hub {
    /// A guest's `sunrise:passage_cross` payload, in its place among the guest's packets:
    /// the move to where it crossed from is checked as a move packet would be (vanilla's
    /// numbers, from the server's last good position, on the ground the server has it on),
    /// though it is no client tick's move. Passed, the crossing goes to the game and true is
    /// returned: the rest of the guest's packets wait for the next tick. Refused, the
    /// client is told why and put back where the server has the player. Malformed or not
    /// a number: kicked, as a move with invalid values is.
    pub(super) fn passage_leg(
        &mut self,
        i: usize,
        payload: CustomPayload,
        ctx: &TickCtx,
        events: &mut Vec<HostEvent>,
        players: &mut impl PlayerProgress,
        riding: &RidingGraph<ServerOccupant>,
    ) -> bool {
        let conn = self.guests[i].conn;
        let cross = match passage_sync::decode_cross(&payload.data) {
            Ok(cross) if !cross.from.iter().any(|v| v.is_nan()) => cross,
            _ => {
                self.kick(conn, invalid_movement());
                return false;
            }
        };
        if let Some(why) = self.passage_refusal(i, players, riding) {
            self.refuse_passage(i, cross.id, why, players);
            return false;
        }
        // No client tick's move: the player's ground flag and look stay as the server has them.
        let body = self.body_of(i, players);
        let flags = u8::from(body.body.on_ground());
        let rot = (body.yaw, body.pitch);
        // The caller reads the position at once, so the report is committed in place, never held.
        self.position_change_with_riding(
            i,
            cross.from,
            rot,
            flags,
            Hearing::Crossing,
            ctx,
            events,
            players,
            riding,
        );
        let g = &self.guests[i];
        let at = self.body_of(i, players).body.position();
        if g.awaiting_teleport.is_some() || at != crossing_source(cross.from) {
            // The move check sent its own correction, or kept the player where they were.
            if g.awaiting_teleport.is_none() {
                self.resend_teleport(i, None, players);
            }
            self.tell_refusal(i, cross.id, Refusal::MoveRefused);
            return false;
        }
        events.push(HostEvent::Packet(conn, Box::new(S::CustomPayload(payload))));
        // Nothing of the guest's overtakes the game's decision, a second crossing least of
        // all: it would move the player before the first is decided from its own `from`.
        true
    }

    /// Why guest `i` may not cross a passage now, whatever the passage: the checks before
    /// the move to where it crossed from, which the game makes again after the mods' veto.
    pub fn passage_refusal(
        &self,
        i: usize,
        players: &impl PlayerBodies,
        riding: &RidingGraph<ServerOccupant>,
    ) -> Option<Refusal> {
        let g = &self.guests[i];
        let body = self.body_of(i, players);
        if body.death.dead {
            Some(Refusal::Dead)
        } else if g.landing || !g.client_loaded(body) {
            Some(Refusal::NotLoaded)
        } else if g.awaiting_teleport.is_some() {
            Some(Refusal::Pending)
        } else if super::moves::guest_is_riding(g, players, riding) {
            Some(Refusal::Riding)
        } else if players.mode_view(g.player).expect(NO_RECORD).is_sleeping() {
            Some(Refusal::Sleeping)
        } else {
            None
        }
    }

    /// The game accepted guest `i`'s crossing: the server moves the player to `to`, turns
    /// its look by `turn` degrees and its motion with `motion`, starts its move checks again
    /// from there (`ServerGamePacketListenerImpl.resetPosition`, as `ServerPlayer.teleport`
    /// and Immersive Portals do), and sends a position packet that is all relative and zero:
    /// the client, already there, stays put and keeps its velocity. Moves until its
    /// confirmation wait, as for any teleport, and the confirmation is checked from `to`.
    /// The fall distance and the flying ticks go on.
    pub fn follow_passage(
        &mut self,
        i: usize,
        to: [f64; 3],
        turn: f32,
        motion: impl FnOnce([f64; 3]) -> [f64; 3],
        players: &mut impl PlayerBodies,
    ) {
        let mut body = players.body_parts(self.guests[i].player).expect(NO_RECORD);
        *body.yaw = wrap_degrees(*body.yaw + turn);
        body.presence.head_yaw = *body.yaw;
        if let Some(m) = body.body.motion_mut() {
            let [x, y, z] = motion([m.velocity.x, m.velocity.y, m.velocity.z]);
            m.velocity = sunrise_core::geometry::Vec3::new(x, y, z);
        }
        self.guests.update(i, |g| g.first_good = to);
        use play::relative::{DELTA_X, DELTA_Y, DELTA_Z, ROTATE_DELTA, X, X_ROT, Y, Y_ROT, Z};
        let all = X | Y | Z | Y_ROT | X_ROT | DELTA_X | DELTA_Y | DELTA_Z | ROTATE_DELTA;
        self.teleport_relative(i, Some(to), all, [0.0; 3], players);
    }

    /// Refuses guest `i`'s crossing of passage `id`: the client is told `why`, then put back
    /// where the server has the player, as Immersive Portals does (`teleportEntityGeneral`
    /// to its own position). The flying ticks go on.
    pub fn refuse_passage(
        &mut self,
        i: usize,
        id: u64,
        why: Refusal,
        players: &mut impl PlayerBodies,
    ) {
        self.tell_refusal(i, id, why);
        self.resend_teleport(i, None, players);
    }

    fn tell_refusal(&self, i: usize, id: u64, why: Refusal) {
        let reason = refusal_code(why);
        self.guests[i].send_passage_sync(&Message::Refused { id, reason });
    }
}

impl Hub {
    /// ServerLevel.removePlayerImmediately: remove the old body and its pairs, not
    /// the connection or the tab-list entry. `respawn` places the new body later.
    pub fn remove_player_for_respawn(&mut self, i: usize, players: &mut impl PlayerBodies) {
        if !self.guests[i].respawning {
            let pose = BodyPose::of(self.body_of(i, players));
            self.guests.retain_body(i, pose);
        }
        let leave_ticket = (self.guests[i].placed && !self.guests[i].is_fake())
            .then(|| (self.guests[i].dimension.clone(), self.guests[i].uuid));
        let id = self.guests.update(i, |g| {
            g.stop_riding();
            g.placed = false;
            g.respawning = true;
            g.pending_move = None;
            super::super::chunk_watch::unwatch_all(&mut self.chunk_watches, g);
            for id in g.tracker.ids() {
                g.send(&C::RemoveEntities(play::RemoveEntities { ids: vec![id] }));
            }
            g.tracker.clear();
            g.sent_chunks.clear();
            g.pending_chunks.remove_all();
            g.recheck_chunks.clear();
            g.tracked_view = None;
            g.viewed.forget_views();
            g.viewed.own.reset();
            g.entity_id
        });
        if let Some((dim, uuid)) = leave_ticket {
            self.record_section_leave(dim, uuid);
        }
        let conn = self.guests[i].incarnation();
        self.remove_viewer_from_all_k9(conn, Some(id as u32));
        self.respawned(id);
    }

    /// ServerLevel.removePlayerImmediately, then addRespawnedPlayer: the other players
    /// lose the dead player's entity (ServerEntity.removePairing) and are sent the
    /// respawned one as a new entity at the next tick. Their clients would otherwise keep
    /// the dead body, lying down, wherever the player goes.
    pub fn respawned(&mut self, id: i32) {
        self.guests
            .update_all(|g| super::super::viewed_levels::entities::forget_entity(g, id));
    }

    /// A respawn point whose block is gone or blocked: the respawning player
    /// is sent NO_RESPAWN_BLOCK_AVAILABLE and says
    /// `block.minecraft.spawn.not_valid` in its chat.
    pub fn missing_respawn_block(&self, conn: u32) {
        self.send_to(
            conn,
            &C::GameEvent(play::GameEvent {
                event: game_event::NO_RESPAWN_BLOCK_AVAILABLE,
                param: 0.0,
            }),
        );
    }

    /// PlayerList.respawn: back to `at` with a fresh start. The vanilla client waits on its
    /// level loading screen from the Respawn packet until the level info's "level chunks load
    /// start" event and the chunk under the player, so the packets follow vanilla's order.
    /// `rotation` is the facing a mod's `player_respawn_position` chose; none
    /// is the level's respawn direction.
    pub fn begin_respawn(
        &mut self,
        i: usize,
        at: [f64; 3],
        rotation: Option<[f32; 2]>,
        keep_attributes: bool,
        ctx: &TickCtx,
        players: &mut impl PlayerProgress,
    ) {
        let info = self.spawn_info(ctx.level, i, 0, ctx.sea_level, &*players);
        self.close_container_for(i, players);
        let abilities = players
            .mode_view(self.guests[i].player)
            .expect(NO_RECORD)
            .abilities_packet();
        let mut body = players.body_parts(self.guests[i].player).expect(NO_RECORD);
        self.guests.update(i, |g| {
            // A new player: a mod's collision exclusions were the dead one's (#3717).
            body.body.collision_exclusions_mut().clear();
            // restartClientLoadTimerAfterRespawn: the client loads a whole new level before it
            // reports it loaded.
            g.load_timeout = super::super::guest::CLIENT_LOADED_TIMEOUT;
            g.loading = true;
            g.sent_health = None;
            g.sent_model_customisation = 0;
            if let Some(entity) = body.body.entity_mut() {
                entity.init_client_info(g.info.main_hand, g.info.model_customisation);
            }
            // ServerPlayer.restoreFrom: the game mode again (onUpdateAbilities).
            g.send(&abilities);
            // The new player faces the level's respawn direction (snapTo), or
            // the one its TeleportTransition carries.
            [*body.yaw, *body.pitch] = rotation.unwrap_or(ctx.spawn_angle);
            g.place(&mut body, at);
            if let Some(motion) = body.body.motion_mut() {
                motion.position = sunrise_core::geometry::Vec3::new(at[0], at[1], at[2]);
            }
            g.send(&C::Respawn(play::Respawn {
                spawn: info,
                keep: i8::from(keep_attributes),
            }));
            // The client's new body needs the full replacement effect state.
            g.sent_effects.clear();
            g.center = None;
            g.view_dirty = false;
            g.sent_chunks.clear();
            g.pending_chunks.remove_all();
            g.recheck_chunks.clear();
            g.tracked_view = None;
            g.tracker.clear();
            g.viewed.own.reset();
        });
        let conn = self.guests[i].incarnation();
        self.remove_viewer_from_all_k9(conn, None);
        self.respawn_teleport(i, players);
        let spawn = self.default_spawn(ctx.spawn, ctx.spawn_angle, ctx.spawn_dimension);
        let progress = self.progress_of(i, &*players);
        let xp = (
            progress.experience.progress,
            progress.experience.level,
            progress.experience.total,
        );
        let list = progress.data.post_effects.clone();
        self.guests.update(i, |g| {
            g.send(&spawn);
            g.send(&C::ChangeDifficulty(play::ChangeDifficulty {
                difficulty: ctx.difficulty,
                locked: ctx.difficulty_locked,
            }));
            g.send(&C::SetExperience(play::SetExperience {
                progress: xp.0,
                level: xp.1,
                total: xp.2,
            }));
            g.sent_xp = Some(xp);
            // ServerPlayer.sendPostEffects.
            g.post_effects_dirty = false;
            g.send(&C::PostEffects(play::PostEffects { effects: list }));
        });
        self.send_active_effects(i, &*players);
        self.send_level_info(i, ctx, true, None);
        self.send_permission_level(i, &*players);
    }

    /// `ServerGamePacketListenerImpl.handleClientCommand` taking the player `PlayerList.respawn` returned: the
    /// listener moves to the fresh body and the old one is released.
    pub fn adopt_respawned_body(&mut self, i: usize) {
        self.guests.adopt_body(i);
    }

    /// The rest of PlayerList.respawn, after sending the command tree.
    pub fn finish_respawn(&mut self, i: usize, players: &mut impl PlayerBodies) {
        let body = self.body_of(i, players);
        // ServerLevel.addRespawnedPlayer: the chunk tracking starts again at the player.
        self.guests.update(i, |g| {
            g.placed = true;
            g.respawning = false;
            g.placed_at = self.ticks;
            let (cx, cz) = g.chunk(body);
            g.send(&C::SetChunkCacheCenter(play::SetChunkCacheCenter {
                x: cx,
                z: cz,
            }));
            g.center = None;
            g.view_dirty = false;
            g.center_sent = Some((cx, cz));
            // ServerPlayer.initInventoryMenu.
        });
        self.record_guest_joined(i, players);
        self.send_inventory(i, players);
        // PlayerList.sendAllPlayerInfo: the replacement's held slot, which a respawn without
        // keep_inventory resets while the client still holds the old selection.
        let g = &self.guests[i];
        g.send(&C::SetHeldSlot(play::SetHeldSlot {
            slot: players.view(g.player).expect(NO_RECORD).selected as i32,
        }));
    }

    /// ServerPlayer.teleport(TeleportTransition) into `ctx.level`:
    /// ClientboundRespawnPacket keeping all data, then vanilla's packet order.
    /// Nothing tracked in the old level is removed one by one: the client drops its whole level.
    ///
    /// Through a `portal`, vanilla finds the exit (an End platform, a Nether
    /// portal, a spawn column) before the teleport; here it is found once
    /// the destination has loaded around `at`. Until [`Self::land`] the
    /// client gets no position, so it stays on its level loading screen
    /// instead of showing the player in the air at `at`.
    pub fn begin_level_change(
        &mut self,
        i: usize,
        at: [f64; 3],
        yaw: f32,
        pitch: Option<f32>,
        portal_cooldown: i32,
        ctx: &TickCtx,
        players: &mut impl PlayerProgress,
    ) -> LevelChange {
        let info = self.spawn_info(ctx.level, i, portal_cooldown, ctx.sea_level, &*players);
        self.close_container_for(i, players);
        let view = self.before_travel(ctx.level, i);
        let g = &self.guests[i];
        g.send(&C::Respawn(play::Respawn {
            spawn: info,
            // ClientboundRespawnPacket.KEEP_ALL_DATA.
            keep: 3,
        }));
        if let Some(level @ sunrise_protocol::viewed_levels::Level::Bound { .. }) = view {
            g.sender.send(sunrise_protocol::viewed_levels::swap(level));
        }
        g.send(&C::ChangeDifficulty(play::ChangeDifficulty {
            difficulty: ctx.difficulty,
            locked: ctx.difficulty_locked,
        }));
        self.send_permission_level(i, &*players);
        LevelChange {
            keep_motion: false,
            at,
            yaw,
            pitch,
            view,
        }
    }

    /// Finish the move after sending the command tree from the player's source state.
    pub fn finish_level_change(
        &mut self,
        i: usize,
        change: LevelChange,
        portal: bool,
        ctx: &TickCtx,
        players: &mut impl PlayerProgress,
    ) {
        let LevelChange {
            keep_motion,
            at,
            yaw,
            pitch,
            view,
        } = change;
        let left = self.guests[i].dimension.clone();
        let entered = self.row(ctx.level).key.id();
        let mut body = players.body_parts(self.guests[i].player).expect(NO_RECORD);
        self.guests.update(i, |g| {
            // Out of the old level with its chunks (ChunkMap.removeEntity).
            super::super::chunk_watch::unwatch_all(&mut self.chunk_watches, g);
            g.dimension = entered.to_owned();
            g.level_entered = self.ticks;
            // A mod's collision exclusions were the old level's (#3717).
            body.body.collision_exclusions_mut().clear();
            // The load timer is not restarted: vanilla resets the client's loaded state on death and
            // respawn only, and covers a level change with its separate `isChangingDimension` term.
            g.center = None;
            g.view_dirty = false;
            *body.yaw = yaw;
            if let Some(pitch) = pitch {
                *body.pitch = pitch;
            }
            g.place(&mut body, at);
            if let Some(entity) = body.body.entity_mut() {
                entity.init_client_info(g.info.main_hand, g.info.model_customisation);
            }
        });
        if self.guests[i].placed && !self.guests[i].is_fake() {
            let uuid = self.guests[i].uuid;
            self.record_section_leave(left.clone(), uuid);
            self.record_guest_joined(i, players);
        }
        // Its chunks, queues and entities left behind, or kept as a viewed level (#3716).
        let viewed_weather = self.leave_level(ctx.level, i, &left, view, players);
        if portal {
            // A teleport still pending from the old level is void: its late
            // acceptance must not move the player back there.
            self.guests.update(i, |g| {
                g.landing = true;
                g.awaiting_teleport = None;
                g.pending_travel_velocity = None;
                g.teleport_counter = (g.teleport_counter + 1) & 0x7FFF_FFFF;
            });
        } else {
            self.guests.update(i, |g| g.first_good = at);
            let velocity = players
                .body_parts(self.guests[i].player)
                .expect(NO_RECORD)
                .body
                .motion_mut()
                .map(|motion| {
                    motion.position = sunrise_core::geometry::Vec3::new(at[0], at[1], at[2]);
                    if !keep_motion {
                        motion.velocity = sunrise_core::geometry::Vec3::ZERO;
                    }
                    motion.velocity.components()
                });
            self.send_position_correction(i, None, 0, [0.0; 3], 0.0, velocity, players);
        }
        let g = &self.guests[i];
        g.send(
            &players
                .mode_view(g.player)
                .expect(NO_RECORD)
                .abilities_packet(),
        );
        self.send_level_info(i, ctx, !portal, viewed_weather);
        // PlayerList.sendAllPlayerInfo: the inventory and the held slot.
        self.send_inventory(i, players);
        let g = &self.guests[i];
        g.send(&C::SetHeldSlot(play::SetHeldSlot {
            slot: players.view(g.player).expect(NO_RECORD).selected as i32,
        }));
        self.send_active_effects(i, &*players);
        let body = self.body_of(i, players);
        let list = self.progress_of(i, &*players).data.post_effects.clone();
        self.guests.update(i, |g| {
            // ServerPlayer.sendPostEffects.
            g.post_effects_dirty = false;
            g.send(&C::PostEffects(play::PostEffects { effects: list }));
            // lastSentExp, lastSentHealth and lastSentFood.
            g.sent_health = None;
            g.sent_xp = None;
            g.sent_model_customisation = 0;
            let (cx, cz) = g.chunk(body);
            g.send(&C::SetChunkCacheCenter(play::SetChunkCacheCenter {
                x: cx,
                z: cz,
            }));
            g.center_sent = Some((cx, cz));
        });
    }

    /// The rest of a portal's [`Self::finish_level_change`] once its exit is found:
    /// the position, LEVEL_CHUNKS_LOAD_START (the client's loading screen
    /// closes once its chunk is in) and TeleportTransition.PLAY_PORTAL_SOUND.
    pub fn land(
        &mut self,
        i: usize,
        at: [f64; 3],
        yaw: f32,
        relatives: i32,
        players: &mut impl PlayerBodies,
    ) {
        use play::relative::{ROTATE_DELTA, Y_ROT};
        use sunrise_core::geometry::Vec3;

        let mut body = players.body_parts(self.guests[i].player).expect(NO_RECORD);
        self.guests.update(i, |g| {
            g.landing = false;
            g.above_ground_ticks = 0;
            g.place(&mut body, at); // hold the exit chunk
            let old_yaw = *body.yaw;
            *body.yaw = if relatives & Y_ROT != 0 {
                old_yaw + yaw
            } else {
                yaw
            };
            let (new_yaw, known) = (*body.yaw, *body.known_movement);
            if let Some(motion) = body.body.motion_mut() {
                motion.yaw = new_yaw;
                motion.position = Vec3::new(at[0], at[1], at[2]);
                // PositionMoveRotation.of uses the client's last known movement.
                // These transitions either keep all delta axes or none and do not
                // rotate pitch when keeping motion.
                motion.velocity = if relatives & ROTATE_DELTA != 0 {
                    let turn = sunrise_core::jmath::to_radians(f64::from(old_yaw - new_yaw)) as f32;
                    known.rotate_x(0.0).rotate_y(turn).add_vector(Vec3::ZERO)
                } else {
                    Vec3::ZERO
                };
            }
        });
        // Send the transition, not the server's resolved motion. The client
        // applies the relative delta to its own potentially newer movement.
        self.send_position_correction(i, Some(at), relatives, [0.0; 3], yaw, None, players);
        let g = &self.guests[i];
        g.send(&C::GameEvent(play::GameEvent {
            event: game_event::LEVEL_CHUNKS_LOAD_START,
            param: 0.0,
        }));
        g.send(&C::LevelEvent(play::LevelEvent {
            kind: 1032,
            pos: [0, 0, 0],
            data: 0,
            global: false,
        }));
    }
}
