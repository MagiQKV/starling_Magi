use super::*;
use crate::game::server_side::players::ServerPlayers;
use sunrise_core::position::BlockPos;
use sunrise_sim::lan::PlayerBodies as _;
use sunrise_sim::store::{base::SHARED_FLAG_FALL_FLYING, classes_generated::EntityC};

impl crate::game::ServerGame<'_> {
    /// `Player.canGlide`: not flying, airborne, not riding, no levitation, and
    /// a glider that its next point of wear won't break.
    pub(in crate::game::server_side) fn guest_can_glide(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
    ) -> Option<bool> {
        let g = self.command_guest_read(lp, conn)?;
        if g.mode.abilities.flying
            || g.body.body.on_ground()
            || self.server_player_vehicle_id(lp, g.row.player).is_some()
        {
            return Some(false);
        }
        self.as_player(lp, conn, |game, lp| {
            game.glider_worn(&lp.common) && lp.common.pl.potion_effects.get("levitation").is_none()
        })
    }
    /// `LivingEntity.updateFallFlying` on the server, once a tick for a
    /// gliding guest: the glide ends once `canGlide` fails; otherwise every
    /// 20th tick wears the glider by one, and every 10th is an
    /// `elytra_glide` game event. Entity.checkFallDistanceAccumulation runs
    /// first: a glide that isn't diving keeps the fall distance at 1.
    pub fn guest_glide_tick(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
        fell: f64,
    ) {
        let Some((key, creative)) = self
            .server
            .lan
            .as_ref()
            .and_then(|host| host.hub.guest(conn))
            .and_then(|g| {
                let players = crate::game::server_side::players::ServerPlayersRef::new(
                    &self.server.players,
                    &lp.common.pl,
                    &lp.pl,
                );
                let mode = sunrise_sim::lan::PlayerRecords::mode_view(&players, g.player)?;
                Some((g.player, mode.creative()))
            })
        else {
            return;
        };
        {
            let mut players =
                ServerPlayers::new(&mut self.server.players, &mut lp.common.pl, &mut lp.pl);
            let Some(mut body) = players.body_parts(key) else {
                return;
            };
            if !body.body.view().fall_flying() {
                if let Some(m) = body.body.motion_mut() {
                    m.fall_fly_ticks = 0;
                }
                return;
            }
            if let Some(m) = body.body.motion_mut()
                && fell > -0.5
                && m.fall_distance > 1.0
            {
                m.fall_distance = 1.0;
            }
        }
        if self.guest_can_glide(lp, conn) != Some(true) {
            let synced_body = {
                let mut players =
                    ServerPlayers::new(&mut self.server.players, &mut lp.common.pl, &mut lp.pl);
                if let Some(mut body) = players.body_parts(key) {
                    body.body.set_fall_flying(false);
                }
                players.current_player_body(key)
            };
            if let Some(body) = synced_body {
                self.sync_player_store_body(lp, body);
            }
            return;
        }
        self.as_player(lp, conn, |game, lp| {
            let Some(p) = lp.common.pl.player.as_mut() else {
                return;
            };
            // updateFallFlying: last tick's count plus one; LivingEntity.tick
            // counts this tick after aiStep.
            let next = p.fall_fly_ticks + 1;
            p.fall_fly_ticks += 1;
            let at = [p.position.x, p.position.y, p.position.z];
            if next % 10 != 0 {
                return;
            }
            if (next / 10) % 2 == 0 && !creative {
                game.wear_glider(lp, 1);
            }
            let ctx = game.player_context(lp, None);
            game.post_game_event(lp, "minecraft:elytra_glide", at, ctx);
        });
    }
    /// `Entity.isInWall`: a suffocating block in the box at the eyes as wide
    /// as 0.8 of the body (0.48 at scale 1, 0.048 at scale 0.1). Suffocating
    /// is a full collision box that is also a full render cube
    /// (`BlockBehaviour.isSuffocating`'s default; glass and the like opt
    /// out), as the mobs' check has it. A block sharing volume with one of
    /// guest `conn`'s collision exclusions is no wall (#3717).
    pub fn in_wall(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        conn: u32,
        at: [f64; 3],
        body: Dimensions,
    ) -> bool {
        let y = (at[1] + f64::from(body.eye_height)).floor() as i32;
        let [xs, zs] = eye_columns(at, body);
        let guest = self.command_guest_read(lp, conn);
        let spared = |x: i32, z: i32| {
            guest.is_some_and(|g| {
                g.body
                    .body
                    .collision_exclusions()
                    .spares(BlockPos::new(x, y, z))
            })
        };
        let in_block = xs.into_iter().any(|x| {
            zs.clone().any(|z| {
                let f = self
                    .common
                    .res
                    .facts()
                    .get(lp.common.lv.world.block(x, y, z));
                f.full_collision && f.solid_render && !spared(x, z)
            })
        });
        // A collider box at the eyes is a wall as well: the crush a moving collider gives.
        in_block
            || guest.is_some_and(|g| {
                let side = f64::from(body.width * 0.8_f32);
                let eye = [at[0], at[1] + f64::from(body.eye_height), at[2]];
                let eyes = || {
                    sunrise_world::moving_colliders::overlaps(
                        sunrise_world::entity_obstruction::EntityIdentity(g.entity_id as u64),
                        sunrise_core::geometry::Aabb::new(
                            sunrise_core::geometry::Vec3::new(
                                eye[0] - side / 2.0,
                                eye[1] - 5.0e-7,
                                eye[2] - side / 2.0,
                            ),
                            sunrise_core::geometry::Vec3::new(
                                eye[0] + side / 2.0,
                                eye[1] + 5.0e-7,
                                eye[2] + side / 2.0,
                            ),
                        ),
                    )
                };
                // The crush is in the level as it stands now, where the guest's committed
                // position is.
                eyes()
            })
    }
    /// ServerGamePacketListenerImpl.handlePlayerCommand START_FALL_FLYING:
    /// `Player.tryToStartFallFlying`, or else `stopFallFlying` (a second
    /// start while gliding ends the glide, as in vanilla).
    pub(in crate::game::server_side) fn lan_start_gliding(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
    ) {
        let Some(g) = self.command_guest_read(lp, conn) else {
            return;
        };
        let start = !g.body.body.fall_flying() && self.guest_can_glide(lp, conn) == Some(true);
        let in_liquid = self
            .as_player(lp, conn, |_game, lp| {
                lp.common
                    .pl
                    .player
                    .as_ref()
                    .is_some_and(|p| p.fluids.was_touching_water || p.is_in_lava())
            })
            .unwrap_or(true);
        let mut changed = None;
        let mut changed_key = None;
        let mut stopped = None;
        if let Some(host) = self.server.lan.as_mut() {
            let mut players =
                ServerPlayers::new(&mut self.server.players, &mut lp.common.pl, &mut lp.pl);
            let _ = host.hub.update_guest(conn, |g| {
                let Some(mut body) = players.body_parts(g.player) else {
                    return;
                };
                let gliding = start && !in_liquid;
                if body.body.view().fall_flying() != gliding {
                    body.body.set_fall_flying(gliding);
                    changed = Some((g.uuid, g.name.clone(), gliding));
                    changed_key = Some(g.player);
                } else if !gliding {
                    stopped = Some(g.player);
                }
            });
        }
        if let Some(key) = changed_key {
            let synced_body = crate::game::server_side::players::ServerPlayersRef::new(
                &self.server.players,
                &lp.common.pl,
                &lp.pl,
            )
            .current_player_body(key);
            if let Some(body) = synced_body {
                self.sync_player_store_body(lp, body);
            }
        }
        if let Some(key) = stopped
            && let Some(body) = self.server.players.player_body_of(key)
        {
            self.ensure_host_store_scope(lp);
            if let Ok(pin) = self
                .server
                .levels
                .0
                .pin_lifetime(lp.common.lv.store.lifetime())
            {
                let mut players =
                    ServerPlayers::new(&mut self.server.players, &mut lp.common.pl, &mut lp.pl);
                if let Some(mut bound) = players.bind_player_body(body) {
                    let mut edit = lp
                        .common
                        .lv
                        .store
                        .edit_server_direct(self.server.levels.0.directory_mut(), pin);
                    // `Player.stopFallFlying` sets then clears the flag, so the unchanged value is still sent.
                    edit.with_synced_bound_player(&mut bound, |mut synced| {
                        if let Some(mut view) = synced.view::<EntityC>() {
                            let flag = SHARED_FLAG_FALL_FLYING as i8;
                            let shared = view.get(EntityC::DATA_SHARED_FLAGS_ID);
                            let _ = view.set(EntityC::DATA_SHARED_FLAGS_ID, shared | flag);
                            let _ = view.set(EntityC::DATA_SHARED_FLAGS_ID, shared & !flag);
                        }
                    });
                    edit.commit();
                }
            }
        }
        if let Some((uuid, name, gliding)) = changed {
            self.native_entity_toggle_glide(lp, uuid, &name, gliding);
        }
    }
    /// `handlePlayerCommand` START_RIDING_JUMP: latches jump power and runs `handleStartJump` immediately on the controlled jumpable mount.
    pub(in crate::game::server_side) fn lan_start_riding_jump(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
        data: i32,
    ) {
        let power = data.clamp(0, 100) as u8;
        if power == 0 {
            return;
        }
        self.as_player(lp, conn, |g, lp| {
            if !g.latch_riding_jump(lp, power) {
                return;
            }
            let Some(vehicle) = g.acting_vehicle(lp) else {
                return;
            };
            let Some(id) = g.entity_wire_id(lp, vehicle) else {
                return;
            };
            let Some(key) = vehicle.entity_key() else {
                return;
            };
            let Some(base) = lp.common.lv.store.base(key).copied() else {
                return;
            };
            let pos = base.position();
            let Some(m) = lp.common.lv.bodies.mobs.get_mut(key) else {
                return;
            };
            let camel = sunrise_sim::mobs::camel::is_camel(m.species()).then_some(id);
            let Some((sound, volume)) =
                crate::game::server_side::mounts::start_riding_jump(m, &base, data)
            else {
                return;
            };
            let at = m.center_at(pos).components();
            // LivingEntity.getSoundSource and Entity.playSound: neutral source at the mount's position.
            let name = format!("minecraft:{sound}");
            g.send_level_sound(
                lp,
                LevelSound::new(&name, at, volume, 1.0).in_source(SoundSource::Neutral),
                None,
            );
            if let Some(id) = camel {
                g.post_entity_event(
                    lp,
                    "minecraft:entity_action",
                    sunrise_sim::mobs::Who::Mob(id),
                );
            }
        });
    }
}

use sunrise_gameplay_common::game::commands_common::CommandsCommonGameExt2 as _;
