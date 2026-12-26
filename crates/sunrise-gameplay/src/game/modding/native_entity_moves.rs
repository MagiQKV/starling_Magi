//! Moving and turning an entity for native server mods, through an
//! `EntityRef` (docs/modding/src/how-to/native-mods.md, "Entity and level handles", #7387):
//! teleport, collided moves, rotation, head and body yaw, facing, size and pushes. Writes move the
//! entity as `/tp` and `/rotate` do, so clients see it as they see those.
//! Reads return `None`, writes false, for a stale handle or on a client.
use super::entity::{Entity as _, EntityHandle, with_entity, with_entity_mut};
use super::{
    Dim,
    commands::{Target, entity_pitch},
    vehicle_teleport::TeleportMotion,
};
use mod_api::{EntityRef, MoveCause, MoveWriteError};
use sunrise_core::geometry::Vec3;
use sunrise_gameplay_common::game::{
    collision_source::Mover, entity_sections::EntitySectionsGameExt1 as _, move_gate::MoveWho,
};
use sunrise_world::entity_move::MoverType;

/// `Level.isInSpawnableBounds` and `/tp`'s limits: 30,000,000 blocks out,
/// 20,000,000 up or down.
pub(in crate::game) fn in_bounds([x, y, z]: [f64; 3]) -> bool {
    (-30_000_000.0..30_000_000.0).contains(&x)
        && (-30_000_000.0..30_000_000.0).contains(&z)
        && (-20_000_000.0..20_000_000.0).contains(&y)
}

/// `Direction.fromYRot`: the horizontal direction a yaw faces.
pub(in crate::game::server_side) fn facing(yaw: f32) -> &'static str {
    const BY_2D: [&str; 4] = ["south", "west", "north", "east"];
    BY_2D[((f64::from(yaw) / 90.0 + 0.5).floor() as i32 & 3) as usize]
}

impl crate::game::ServerGame<'_> {
    /// Moves the entity to `pos` in its level (`Entity.teleportTo`), as
    /// `/tp` does: a player is placed there and told, a rider gets off. With
    /// `rotation` (yaw, pitch in degrees) it also turns. False for a position
    /// outside the world's bounds, for wall-mounted entities or dragon parts, or when the
    /// requested rotation cannot be stored.
    pub fn entity_teleport_to(
        &mut self,
        entity: EntityRef,
        pos: [f64; 3],
        rotation: Option<[f32; 2]>,
    ) -> bool {
        let Some(t) = self.teleport_target(entity, pos, rotation) else {
            return false;
        };
        self.teleport_to(t, pos, rotation, true);
        self.teleport_stops(t);
        true
    }
    /// Sends the entity to `pos` in the level `dimension` (`Entity.teleport`
    /// with a portal's transition, `TeleportMotion::Keep`): the level opens if
    /// it isn't, the entity keeps its motion, a player arrives after the
    /// current tick, a vehicle takes its passengers along. In the entity's own
    /// level it is `entity_teleport_to` with the motion kept. False for what
    /// `entity_teleport_to` refuses, a dimension that isn't registered, and
    /// kinds that cannot change level here (`teleport_target_across`). An entity of a parked
    /// level moves from that level, entered for the move as `/execute in` enters it; false
    /// inside a transaction, which journals the level in place only.
    pub fn entity_teleport_to_level(
        &mut self,
        entity: EntityRef,
        dimension: &str,
        pos: [f64; 3],
        rotation: Option<[f32; 2]>,
    ) -> bool {
        if let Some(t) = self.parked_entity_target(entity) {
            return self.common.transactions.is_empty()
                && self
                    .in_target_level(t, |game| {
                        game.entity_teleport_to_level(entity, dimension, pos, rotation)
                    })
                    .unwrap_or(false);
        }
        let Some(t) = self.teleport_target(entity, pos, rotation) else {
            return false;
        };
        if !Dim::exists(dimension) {
            return false;
        }
        self.teleport_to_level(t, Dim::from_id(dimension), pos, rotation)
    }
    /// A mod sends `t` to `pos` in `level` (`Entity.teleport` with a
    /// `TeleportTransition` that keeps the motion, `TeleportMotion::Keep`): in
    /// its own level when that is `level`, else as `/tp` into another level
    /// does. False for a kind that only moves within its level (armor stands,
    /// falling blocks, ...; `teleport_target_across`), a player who is not a
    /// server guest, or a transfer the game could not make. A fake player
    /// stays, and the call is true.
    pub fn teleport_to_level(
        &mut self,
        t: Target,
        level: Dim,
        pos: [f64; 3],
        rotation: Option<[f32; 2]>,
    ) -> bool {
        if self.target_level(t) == level {
            let motion = self.transition_motion(t);
            self.teleport_to(t, pos, rotation, true);
            if let Some(motion) = motion {
                self.restore_transition_motion(t, motion);
            }
            return true;
        }
        self.teleport_across(t, level, pos, rotation, true, TeleportMotion::Keep)
            .unwrap_or(false)
    }
    /// What a teleport of `entity` to `pos` moves, when `/tp` could place it there.
    fn teleport_target(
        &self,
        entity: EntityRef,
        pos: [f64; 3],
        rotation: Option<[f32; 2]>,
    ) -> Option<Target> {
        let t = self.native_entity_target(entity)?;
        if !in_bounds(pos)
            || matches!(
                t,
                Target::Frame(_) | Target::Painting(_) | Target::DragonPart(_)
            )
            || rotation.is_some_and(|r| {
                !r.iter().all(|v| v.is_finite())
                    || !matches!(
                        t,
                        Target::Player
                            | Target::Guest(_)
                            | Target::Mob(_)
                            | Target::Other(_)
                            | Target::General(_)
                    )
            })
        {
            return None;
        }
        Some(t)
    }
    /// Resolves `entity` for a server-side movement write, distinguishing an unavailable host
    /// from a stale handle.
    pub(in crate::game::server_side) fn server_entity_target_for_move_write(
        &self,
        entity: EntityRef,
    ) -> Result<Target, MoveWriteError> {
        if !self.common.is_logical_server() || self.common.native_lifecycle.epoch().is_none() {
            return Err(MoveWriteError::Unavailable);
        }
        self.native_entity_target(entity)
            .ok_or(MoveWriteError::Stale)
    }

    /// Vanilla `Entity.canSimulateMovement` on the server: false only for a vehicle controlled
    /// by a player (`!isLocalInstanceAuthoritative()`); a server player itself is simulated
    /// on the server (`AUTHORITATIVE_SIDE_AND_SERVER`).
    fn server_can_simulate_movement(&self, target: Target, entity: EntityRef) -> bool {
        if matches!(target, Target::Boat(_) | Target::Mob(_))
            && let Some(driver) = self.entity_controlling_passenger(entity)
            && matches!(
                self.native_entity_target(driver.entity()),
                Some(Target::Player | Target::Guest(_))
            )
        {
            return false;
        }
        true
    }

    /// Places the entity at `pos` in place (`Entity.setPos`), without collision, teleport
    /// packets, dismounting, rotation changes or velocity changes.
    pub fn entity_set_pos(
        &mut self,
        entity: EntityRef,
        pos: [f64; 3],
    ) -> Result<(), MoveWriteError> {
        if !pos.iter().all(|v| v.is_finite()) {
            return Err(MoveWriteError::NotFinite);
        }
        let t = self.server_entity_target_for_move_write(entity)?;
        let from = match t {
            Target::Player | Target::Guest(_) => None,
            _ => super::commands_server::targets::with_server_entity_projection(self, t, |body| {
                body.projected_position().components()
            }),
        };
        let v = Vec3::new(pos[0], pos[1], pos[2]);
        match t {
            Target::Player => {
                let conn = self.server.lan_acting.ok_or(MoveWriteError::Unavailable)?;
                self.common
                    .player
                    .as_mut()
                    .ok_or(MoveWriteError::Unavailable)?
                    .position = v;
                self.server
                    .lan
                    .as_mut()
                    .ok_or(MoveWriteError::Unavailable)?
                    .hub
                    .update_guest(conn, |g| g.position = pos)
                    .ok_or(MoveWriteError::Unavailable)?;
                self.entity_section_moved_id(entity.id());
                self.tell_entity_sections();
                return Ok(());
            }
            Target::Guest(conn) => {
                self.server
                    .lan
                    .as_mut()
                    .ok_or(MoveWriteError::Unavailable)?
                    .hub
                    .update_guest(conn, |g| {
                        g.position = pos;
                        if let Some(m) = g.motion.as_deref_mut() {
                            m.position = v;
                        }
                    })
                    .ok_or(MoveWriteError::Unavailable)?;
                if self.target_level(t) == self.common.dim {
                    self.entity_section_moved_id(entity.id());
                    self.tell_entity_sections();
                } else {
                    let _ = self.in_target_level(t, |game| {
                        game.entity_section_moved_id(entity.id());
                        game.tell_entity_sections();
                    });
                }
                return Ok(());
            }
            Target::Frame(_) | Target::Painting(_) | Target::Knot(_) | Target::DragonPart(_) => {
                return Err(MoveWriteError::Unavailable);
            }
            Target::Dragon(id) => {
                self.common
                    .entities
                    .dragon
                    .as_mut()
                    .filter(|d| d.id == id)
                    .ok_or(MoveWriteError::Stale)?
                    .position = v;
                self.common.place_dragon_parts();
            }
            Target::Hook(id) => {
                let (_, caster) = self.fishing_hook_by_id(id).ok_or(MoveWriteError::Stale)?;
                self.caster_hook_mut(caster)
                    .ok_or(MoveWriteError::Unavailable)?
                    .position = v;
            }
            Target::Crystal(id) => {
                self.common
                    .entities
                    .crystals
                    .iter_mut()
                    .find(|c| c.id == id)
                    .ok_or(MoveWriteError::Stale)?
                    .position = v;
            }
            Target::Cushion(id) => {
                let c = self
                    .common
                    .entities
                    .cushions
                    .iter_mut()
                    .find(|c| c.id == id)
                    .ok_or(MoveWriteError::Stale)?;
                c.position = v;
                c.pos = [v.x.floor() as i32, v.y.floor() as i32, v.z.floor() as i32];
            }
            Target::Fangs(id) => {
                let i = self
                    .common
                    .entities
                    .fangs
                    .list
                    .iter()
                    .position(|e| e.id == id)
                    .ok_or(MoveWriteError::Stale)?;
                self.common.entities.fangs.list.update(i, |f| f.pos = pos);
            }
            Target::Cloud(id) => {
                let i = self
                    .common
                    .entities
                    .breath_clouds
                    .iter()
                    .position(|e| e.id == id)
                    .ok_or(MoveWriteError::Stale)?;
                self.common.entities.breath_clouds.update(i, |c| c.at = pos);
            }
            Target::Spawner(id) => {
                let i = self
                    .common
                    .entities
                    .ominous_spawners
                    .iter()
                    .position(|e| e.id == id)
                    .ok_or(MoveWriteError::Stale)?;
                self.common
                    .entities
                    .ominous_spawners
                    .update(i, |s| s.position = pos);
            }
            Target::Bolt(id) => {
                let i = self
                    .common
                    .entities
                    .bolts
                    .iter()
                    .position(|e| e.id == id)
                    .ok_or(MoveWriteError::Stale)?;
                self.common.entities.bolts.update(i, |b| b.at = pos);
            }
            Target::Other(id) => {
                let i = self
                    .server
                    .others
                    .0
                    .iter()
                    .position(|e| e.id == id)
                    .ok_or(MoveWriteError::Stale)?;
                self.server.others.0.update(i, |o| o.position = v);
            }
            _ => {
                let h = self
                    .common
                    .native_walk_entity(entity.id())
                    .ok_or(MoveWriteError::Unavailable)?;
                with_entity_mut!(self, h, e => *e.position_mut() = v);
            }
        }
        if let Some(from) = from {
            self.entity_section_entered(entity.id(), from, pos);
        }
        self.entity_section_moved_id(entity.id());
        self.tell_entity_sections();
        Ok(())
    }

    /// Moves the entity by `delta` as `Entity.move(cause, delta)` does: collided, stepping,
    /// through the `entity_move` hook. On a server player, moves the server copy in place
    /// without sending a packet.
    pub fn entity_move_by(
        &mut self,
        entity: EntityRef,
        delta: [f64; 3],
        cause: MoveCause,
    ) -> Result<[f64; 3], MoveWriteError> {
        if !delta.iter().all(|v| v.is_finite()) {
            return Err(MoveWriteError::NotFinite);
        }
        let t = self.server_entity_target_for_move_write(entity)?;
        let mover = sunrise_sim::move_gate::mover_of(cause).ok_or(MoveWriteError::Unavailable)?;
        if cause == MoveCause::SelfMovement && !self.server_can_simulate_movement(t, entity) {
            return Err(MoveWriteError::NotSimulatedHere);
        }
        if matches!(t, Target::Player | Target::Guest(_)) {
            let conn = match t {
                Target::Player => self.server.lan_acting.ok_or(MoveWriteError::Unavailable)?,
                Target::Guest(conn) => conn,
                _ => return Err(MoveWriteError::Unavailable),
            };
            return self
                .in_target_level(t, |game| {
                    game.in_this_levels_colliders(|game| {
                        game.move_player_by(t, conn, entity.id(), mover, delta)
                    })
                })
                .ok_or(MoveWriteError::Unavailable)?;
        }
        let handle = self
            .common
            .native_walk_entity(entity.id())
            .ok_or(MoveWriteError::Unavailable)?;
        let [x, y, z] = delta;
        let moved = self.move_listed_entity(handle, mover, Vec3::new(x, y, z));
        Ok(moved.components())
    }
    /// Turns the entity to `yaw` and `pitch` in degrees (`Entity.setYRot`,
    /// `setXRot`): the pitch wraps and is clamped to -90..90. False for kinds
    /// whose rotation Sunrise does not fully store, or an unavailable player.
    /// Does not teleport or dismount.
    pub(in crate::game) fn entity_set_rotation(
        &mut self,
        entity: EntityRef,
        yaw: f32,
        pitch: f32,
    ) -> bool {
        let Some(t) = self.native_entity_target(entity) else {
            return false;
        };
        if !yaw.is_finite() || !pitch.is_finite() {
            return false;
        }
        let pitch = entity_pitch(pitch);
        match t {
            Target::Player | Target::Guest(_) => {
                self.for_player(t, |g| {
                    if g.player.is_none() {
                        return false;
                    }
                    g.yaw = yaw;
                    g.pitch = pitch;
                    true
                }) == Some(true)
            }
            Target::Mob(id) => {
                let Some(m) = self
                    .common
                    .entities
                    .mobs
                    .iter_mut()
                    .find(|m| m.core.id == id)
                else {
                    return false;
                };
                m.yaw = yaw;
                m.head_pitch = pitch;
                m.needs_sync = true;
                true
            }
            Target::Other(id) => {
                let Some(i) = self.server.others.0.iter().position(|o| o.id == id) else {
                    return false;
                };
                self.server.others.0.update(i, |o| {
                    o.yaw = yaw;
                    o.pitch = pitch;
                });
                true
            }
            Target::General(id) => {
                let Some(row) = self.common.entities.general.row_mut(id) else {
                    return false;
                };
                row.rotation = [yaw, pitch];
                true
            }
            _ => false,
        }
    }
    /// The yaw of the entity's head (`Entity.getYHeadRot`): a mob's or a
    /// player's own, zero for the kinds without a head.
    pub(in crate::game) fn entity_head_yaw(&self, entity: EntityRef) -> Option<f32> {
        let t = self.native_entity_target(entity)?;
        if let Some(g) = self.native_target_guest(t) {
            return Some(g.head_yaw);
        }
        match t {
            Target::Mob(id) => Some(
                self.common
                    .entities
                    .mobs
                    .iter()
                    .find(|m| m.core.id == id)?
                    .head_yaw,
            ),
            Target::Stand(id) => Some(
                self.entities
                    .armor_stands
                    .iter()
                    .find(|a| a.core.id == id)?
                    .head_yaw,
            ),
            _ => Some(0.0),
        }
    }
    /// `LivingEntity.yBodyRot`: the living entity's authoritative body on a server.
    pub(in crate::game) fn entity_body_yaw(&self, entity: EntityRef) -> Option<f32> {
        match self.native_entity_target(entity)? {
            Target::Mob(id) => Some(
                self.common
                    .entities
                    .mobs
                    .iter()
                    .find(|m| m.core.id == id)?
                    .body_yaw,
            ),
            Target::Stand(id) => Some(
                self.entities
                    .armor_stands
                    .iter()
                    .find(|a| a.core.id == id)?
                    .body_yaw,
            ),
            Target::Dragon(_) => Some(self.common.entities.dragon.as_ref()?.body_yaw),
            t @ (Target::Player | Target::Guest(_)) => Some(self.native_player_body(t)?.body_yaw),
            _ => None,
        }
    }

    /// `LivingEntity.setYBodyRot`, including the vanilla subclass overrides.
    pub(in crate::game) fn entity_set_body_yaw(
        &mut self,
        entity: EntityRef,
        yaw: f32,
    ) -> Result<bool, mod_api::LevelWriteError> {
        Ok(match self.native_entity_target(entity) {
            Some(Target::Mob(id)) => {
                let Some(m) = self
                    .common
                    .entities
                    .mobs
                    .iter_mut()
                    .find(|m| m.core.id == id)
                else {
                    return Ok(false);
                };
                use sunrise_sim::mobs::Species;
                // Silverfish and endermites call Entity.setYRot too. Only that
                // side effect rejects non-finite values, not the body assignment.
                if matches!(m.species(), Species::Silverfish | Species::Endermite)
                    && yaw.is_finite()
                {
                    m.yaw = yaw;
                }
                m.body_yaw = yaw;
                true
            }
            Some(Target::Stand(id)) => {
                let Some(a) = self
                    .entities
                    .armor_stands
                    .iter_mut()
                    .find(|a| a.core.id == id)
                else {
                    return Ok(false);
                };
                a.previous_yaw = yaw;
                a.previous_body_yaw = yaw;
                a.head_yaw = yaw;
                a.previous_head_yaw = yaw;
                true
            }
            Some(Target::Dragon(_)) => self.common.entities.dragon.as_mut().is_some_and(|d| {
                d.body_yaw = yaw;
                true
            }),
            Some(t @ (Target::Player | Target::Guest(_))) => {
                self.native_player_body_mut(t).is_some_and(|p| {
                    p.body_yaw = yaw;
                    true
                })
            }
            _ => false,
        })
    }
    /// Turns a mob's head to `yaw` (`Entity.setYHeadRot`); its body follows
    /// as its AI turns it. Players' heads can turn too; false for other kinds
    /// or an unavailable player.
    pub fn entity_set_head_yaw(&mut self, entity: EntityRef, yaw: f32) -> bool {
        if !yaw.is_finite() {
            return false;
        }
        match self.native_entity_target(entity) {
            Some(Target::Mob(id)) => {
                match self
                    .common
                    .entities
                    .mobs
                    .iter_mut()
                    .find(|m| m.core.id == id)
                {
                    Some(m) => {
                        m.head_yaw = yaw;
                        m.needs_sync = true;
                        true
                    }
                    None => false,
                }
            }
            Some(t @ (Target::Player | Target::Guest(_))) => {
                let conn = match t {
                    Target::Player => self.server.lan_acting,
                    Target::Guest(conn) => Some(conn),
                    _ => None,
                };
                conn.and_then(|conn| {
                    self.server
                        .lan
                        .as_mut()?
                        .hub
                        .update_guest(conn, |g| g.head_yaw = yaw)
                })
                .is_some()
            }
            _ => false,
        }
    }
    /// The horizontal direction the entity faces (`Entity.getDirection`):
    /// `north`, `south`, `east` or `west`.
    pub(in crate::game) fn entity_direction(&self, entity: EntityRef) -> Option<&'static str> {
        let t = self.native_entity_target(entity)?;
        Some(facing(self.target_rotation(t)[0]))
    }
    /// The entity's width and height (`Entity.getBbWidth`, `getBbHeight`):
    /// its box's, so a baby's or a scaled entity's own.
    pub(in crate::game) fn entity_dimensions(&self, entity: EntityRef) -> Option<[f64; 2]> {
        let [min, max] = self.entity_bounding_box(entity)?;
        Some([max[0] - min[0], max[1] - min[1]])
    }
    /// Adds `delta` to the entity's velocity (`Entity.push(double, double, double)`) and marks
    /// `needsSync` so tracking players receive `ClientboundSetEntityMotionPacket`. For a server
    /// player, trackers are told and the pushed player's own client is not.
    pub fn entity_push(
        &mut self,
        entity: EntityRef,
        delta: [f64; 3],
    ) -> Result<(), MoveWriteError> {
        if !delta.iter().all(|v| v.is_finite()) {
            return Err(MoveWriteError::NotFinite);
        }
        let target = self.server_entity_target_for_move_write(entity)?;
        let [x, y, z] = delta;
        let add = Vec3::new(x, y, z);
        if matches!(target, Target::Player | Target::Guest(_)) {
            let (conn, motion) = self
                .player_motion_mut(target)
                .ok_or(MoveWriteError::Unavailable)?;
            let next = motion.velocity.add_vector(add);
            if !next.is_finite() {
                return Err(MoveWriteError::NotFinite);
            }
            motion.velocity = next;
            self.server
                .lan
                .as_mut()
                .ok_or(MoveWriteError::Unavailable)?
                .hub
                .update_guest(conn, |g| g.needs_sync = true)
                .ok_or(MoveWriteError::Unavailable)?;
            return Ok(());
        }
        let h = self
            .common
            .native_walk_entity(entity.id())
            .ok_or(MoveWriteError::Unavailable)?;
        let next = with_entity!(self, h, e => e.velocity().add_vector(add));
        if !next.is_finite() {
            return Err(MoveWriteError::NotFinite);
        }
        with_entity_mut!(self, h, e => *e.velocity_mut() = next);
        match h {
            EntityHandle::Mob(i) => self.common.entities.mobs[i].needs_sync = true,
            EntityHandle::Item(i) => self.common.entities.dropped[i].needs_sync = true,
            _ => {
                self.common.persist.needs_sync_entities.insert(entity.id());
            }
        }
        Ok(())
    }

    /// Marks `Entity.syncVelocity` so the next tracking tick sends
    /// `ClientboundSetEntityMotionPacket` to every player tracking this entity and (for a
    /// server player) to the player's own client.
    pub fn entity_sync_velocity(&mut self, entity: EntityRef) -> Result<(), MoveWriteError> {
        let target = self.server_entity_target_for_move_write(entity)?;
        if matches!(target, Target::Player | Target::Guest(_)) {
            let (conn, _) = self
                .player_motion_mut(target)
                .ok_or(MoveWriteError::Unavailable)?;
            self.server
                .lan
                .as_mut()
                .ok_or(MoveWriteError::Unavailable)?
                .hub
                .update_guest(conn, |g| g.sync_velocity = true)
                .ok_or(MoveWriteError::Unavailable)?;
            return Ok(());
        }
        self.common
            .persist
            .sync_velocity_entities
            .insert(entity.id());
        Ok(())
    }
    /// Update the resolved player's body, in place for its own turn or in its guest record.
    /// The resolver already excludes displaced outer players. Send to the owning client only.
    pub(in crate::game::server_side) fn write_player_velocity(
        &mut self,
        target: Target,
        change: impl FnOnce(Vec3) -> Option<Vec3>,
    ) -> bool {
        let Some((conn, motion)) = self.player_motion_mut(target) else {
            return false;
        };
        let Some(velocity) = change(motion.velocity) else {
            return false;
        };
        motion.velocity = velocity;
        self.send_guest_motion(conn, Some(velocity));
        true
    }

    /// Put back a player's own random after a copy of it drew for them.
    pub(in crate::game::server_side) fn write_player_random(
        &mut self,
        target: Target,
        random: sunrise_core::random::EntityRandom,
    ) {
        if let Some((_, motion)) = self.player_motion_mut(target) {
            motion.random = random;
        }
    }

    /// The body of the acting player or a guest, with its connection, during or outside a turn.
    pub(in crate::game::server_side) fn player_motion_mut(
        &mut self,
        target: Target,
    ) -> Option<(u32, &mut sunrise_sim::motion::PlayerMotion)> {
        let conn = match target {
            Target::Player => self.server.lan_acting,
            Target::Guest(conn) => Some(conn),
            _ => None,
        }?;
        let host = self.server.lan.as_mut()?;
        let motion = if target == Target::Player {
            host.hub.guest(conn).and(self.common.player.as_mut())
        } else {
            host.hub.guests.motion_mut(conn)
        }?;
        Some((conn, motion))
    }

    /// Moves a server player's copy in place by `delta` through the level (`Entity.move`) after
    /// the `entity_move` hook has heard it, without sending a packet.
    fn move_player_by(
        &mut self,
        t: Target,
        conn: u32,
        entity_id: u32,
        mover: MoverType,
        delta: [f64; 3],
    ) -> Result<[f64; 3], MoveWriteError> {
        let acting = t == Target::Player;
        // The hook hears the move once, as `Entity.move` begins; a cancel is a move of nothing.
        let who = if acting {
            MoveWho::Player
        } else {
            MoveWho::Guest(conn)
        };
        let gate = self.entity_move(who, mover, Vec3::new(delta[0], delta[1], delta[2]));
        if gate.skipped() {
            return Ok([0.0; 3]);
        }
        let delta = gate.delta().components();
        if !delta.iter().all(|v| v.is_finite()) {
            return Err(MoveWriteError::NotFinite);
        }
        let (from, spectator) = {
            let host = self
                .server
                .lan
                .as_ref()
                .ok_or(MoveWriteError::Unavailable)?;
            let guest = host.hub.guest(conn).ok_or(MoveWriteError::Stale)?;
            let from = if acting {
                self.common
                    .player
                    .as_ref()
                    .ok_or(MoveWriteError::Unavailable)?
                    .position
                    .components()
            } else {
                guest.position
            };
            (from, guest.spectator())
        };
        let delta = if !spectator && mover == MoverType::Piston {
            let time = self.common.world.game_time;
            let (_, motion) = self
                .player_motion_mut(t)
                .ok_or(MoveWriteError::Unavailable)?;
            let limited = motion
                .piston
                .limit(Vec3::new(delta[0], delta[1], delta[2]), || {
                    Ok::<i64, ()>(time)
                })
                .unwrap_or(Vec3::ZERO);
            if limited == Vec3::ZERO {
                return Ok([0.0; 3]);
            }
            limited.components()
        } else {
            delta
        };
        let to = [from[0] + delta[0], from[1] + delta[1], from[2] + delta[2]];
        if !to.iter().all(|v| v.is_finite()) {
            return Err(MoveWriteError::NotFinite);
        }
        // A spectator goes through everything, as its moves are not checked.
        let reached = if spectator {
            to
        } else {
            // The solid entities (boats, shulkers, a still happy ghast) the player may meet.
            let entities = self.entity_collisions(Mover::PlayerAt { feet_y: from[1] });
            self.server
                .lan
                .as_ref()
                .ok_or(MoveWriteError::Unavailable)?
                .hub
                .settle_conn(
                    conn,
                    from,
                    to,
                    &self.common.world,
                    self.common.collision,
                    self.common.border.geometry(),
                    &entities,
                )
                .ok_or(MoveWriteError::Unavailable)?
        };
        let target = Vec3::new(reached[0], reached[1], reached[2]);
        if acting {
            self.common
                .player
                .as_mut()
                .ok_or(MoveWriteError::Unavailable)?
                .position = target;
            self.server
                .lan
                .as_mut()
                .ok_or(MoveWriteError::Unavailable)?
                .hub
                .update_guest(conn, |g| g.position = reached)
                .ok_or(MoveWriteError::Unavailable)?;
        } else {
            self.server
                .lan
                .as_mut()
                .ok_or(MoveWriteError::Unavailable)?
                .hub
                .update_guest(conn, |g| {
                    g.position = reached;
                    if let Some(m) = g.motion.as_deref_mut() {
                        m.position = target;
                    }
                })
                .ok_or(MoveWriteError::Unavailable)?;
        }
        self.entity_section_moved_id(entity_id);
        self.tell_entity_sections();
        Ok([
            reached[0] - from[0],
            reached[1] - from[1],
            reached[2] - from[2],
        ])
    }
}

use sunrise_gameplay_common::game::collision_source::CollisionSourceGameExt1 as _;

use sunrise_gameplay_common::game::commands_common::CommandsCommonGameExt2 as _;

use sunrise_gameplay_common::game::move_gate::MoveGateGameExt1 as _;

use sunrise_gameplay_common::game::native_entity_motion_values::NativeEntityMotionValuesGameExt1 as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt5 as _;

#[cfg(any(test, feature = "parity-fixtures"))]
pub(in crate::game) mod tests {
    #[cfg(test)]
    use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;

    #[test]
    #[ignore = "daily"]
    fn native_move_set_pos_files_a_crossing_independent_of_spatial_reads() {
        use crate::game::native_entity_refs::tests::{
            prepare_entity_ticking_neighborhood, with_game,
        };
        use sunrise_core::position::ChunkPos;

        with_game(|game| {
            prepare_entity_ticking_neighborhood(game, ChunkPos::new(0, 0));
            let level = mod_api::LevelRef::new(
                game.common.native_lifecycle.epoch().unwrap(),
                game.common.dim.key(),
            );
            let kinds = ["end_crystal", "armor_stand", "pig", "oak_boat", "minecart"];
            let timings = [(true, false), (false, false), (true, true)];
            for (case, (kind, (query_first, late_arrival))) in kinds
                .into_iter()
                .flat_map(|kind| timings.map(|timing| (kind, timing)))
                .enumerate()
            {
                let kind = format!("minecraft:{kind}");
                let fixture_uuid = |rank| [0, 0, case as i32, rank];
                let summon = |game: &mut crate::game::ServerGame<'_>, rank, y| {
                    let nbt = format!("{{UUID:[I;0,0,{case},{rank}]}}");
                    let target = game
                        .summon_with_nbt(&kind, [4.0, y, 4.0], &nbt)
                        .unwrap()
                        .unwrap();
                    game.resident_target_id(target).unwrap()
                };
                let a = summon(game, 1, 62.0);
                let a = game.entity(a).unwrap();
                if !late_arrival {
                    summon(game, 2, 66.0);
                }
                if query_first {
                    game.level_entities_in(level, [0.0, 48.0, 0.0], [16.0, 80.0, 16.0])
                        .unwrap();
                }
                game.entity_set_pos(a, [4.0, 66.0, 4.0]).unwrap();
                if late_arrival {
                    summon(game, 2, 66.0);
                }
                let (columns, _) = game.snapshot_entity_chunks(
                    &std::collections::HashSet::from([(0, 0)]),
                    crate::game::persist::EntitySnapshot::Structure,
                );
                let order: Vec<_> = columns[0]
                    .1
                    .iter()
                    .filter_map(|tag| {
                        let uuid = sunrise_sim::entity_nbt::uuid(tag)?;
                        if uuid == fixture_uuid(1) {
                            Some("A")
                        } else if uuid == fixture_uuid(2) {
                            Some("B")
                        } else {
                            None
                        }
                    })
                    .collect();
                let expected = if late_arrival { ["A", "B"] } else { ["B", "A"] };
                assert_eq!(order, expected, "{kind}, query={query_first}");
            }
        });
    }

    #[test]
    #[ignore = "daily"]
    fn native_move_by_files_listed_body_crossings() {
        use crate::game::native_entity_refs::tests::{
            prepare_entity_ticking_neighborhood, with_game,
        };
        use mod_api::MoveCause;
        use sunrise_core::position::ChunkPos;

        with_game(|game| {
            prepare_entity_ticking_neighborhood(game, ChunkPos::new(0, 0));
            for kind in [
                "minecraft:armor_stand",
                "minecraft:pig",
                "minecraft:oak_boat",
                "minecraft:minecart",
            ] {
                let source = game
                    .summon_with_nbt(kind, [4.0, 62.0, 4.0], "{}")
                    .unwrap()
                    .unwrap();
                let source = game
                    .entity(game.resident_target_id(source).unwrap())
                    .unwrap();
                let destination = game
                    .summon_with_nbt(kind, [8.0, 66.0, 8.0], "{}")
                    .unwrap()
                    .unwrap();
                let destination = game.resident_target_id(destination).unwrap();
                assert_eq!(
                    game.entity_move_by(source, [0.0, 4.0, 0.0], MoveCause::SelfMovement)
                        .unwrap(),
                    [0.0, 4.0, 0.0]
                );
                let entry = game
                    .common
                    .resident_entities
                    .table
                    .get_mut()
                    .section_entry_order();
                assert!(
                    entry(source.id()).unwrap() > entry(destination).unwrap(),
                    "{kind}"
                );
            }
        });
    }

    #[test]
    #[ignore = "daily"]
    fn moves_and_pushes_a_live_mob() {
        use crate::game::native_entity_refs::tests::{fixture_resident_column, with_game};
        use sunrise_core::geometry::Vec3;
        use sunrise_sim::mobs::Mob;

        with_game(|game| {
            let kind = game
                .res
                .mob_types()
                .get("minecraft:zombie")
                .unwrap()
                .clone();
            let mut mob = Mob::new(12, kind, Vec3::ZERO, 0.0);
            mob.ai.nav.path = Some(sunrise_sim::mobs::path::Path {
                nodes: Vec::new(),
                next: 0,
                target: [1, 64, 1],
                dist_to_target: 0.0,
                reached: true,
            });
            mob.extra.mount = Some(42);
            mob.extra.passenger = true;
            mob.fall_distance = 5.0;
            mob.core.velocity.y = -2.0;
            fixture_resident_column(&mut game.world, (0, 0));
            game.entities.mobs.push(mob);
            let entity = game.entity(12).unwrap();
            fixture_resident_column(&mut game.world, (0, -1));
            assert!(entity.teleport_to(game, [5.0, 70.0, -3.0], Some([90.0, 120.0])));
            let mob = &game.entities.mobs[0];
            assert!(mob.ai.nav.path.is_none());
            assert!(mob.extra.mount.is_none());
            assert!(!mob.extra.passenger);
            assert_eq!(mob.fall_distance, 5.0);
            assert_eq!(mob.core.velocity.y, 0.0);
            assert_eq!(entity.position(game), Some([5.0, 70.0, -3.0]));
            assert_eq!(entity.rotation(game), Some([90.0, 90.0]));
            assert_eq!(entity.head_yaw(game), Some(90.0));
            let before = entity.delta_movement(game).unwrap();
            assert!(entity.set_rotation(game, 15.0, 360.0));
            assert_eq!(entity.rotation(game), Some([15.0, 0.0]));
            assert_eq!(entity.head_yaw(game), Some(90.0));
            assert_eq!(entity.position(game), Some([5.0, 70.0, -3.0]));
            assert_eq!(entity.delta_movement(game), Some(before));
            assert!(entity.teleport_to(game, [5.0, 70.0, -3.0], Some([0.0, 450.0])));
            assert_eq!(entity.rotation(game), Some([0.0, 90.0]));
            assert_eq!(entity.push(game, [1.0, 2.0, -1.0]), Ok(()));
            assert_eq!(
                entity.delta_movement(game),
                Some([before[0] + 1.0, before[1] + 2.0, before[2] - 1.0])
            );
            assert!(!entity.teleport_to(game, [f64::NAN, 0.0, 0.0], None));
            assert_eq!(
                entity.push(game, [0.0, f64::INFINITY, 0.0]),
                Err(mod_api::MoveWriteError::NotFinite)
            );
            game.entities
                .armor_stands
                .push(sunrise_sim::entities::ArmorStand::new(13, Vec3::ZERO, 0.0));
            let stand = game.entity(13).unwrap();
            assert!(!stand.set_rotation(game, 30.0, 10.0));
            game.server
                .others
                .0
                .push(super::super::commands::OtherEntity {
                    size_answer: None,
                    attachment_lifetime: Default::default(),
                    knot_check: None,
                    eye: None,
                    join: Default::default(),
                    display: None,
                    interaction: None,
                    id: 14,
                    kind: "minecraft:marker".into(),
                    position: Vec3::ZERO,
                    yaw: 60.0,
                    pitch: 0.0,
                });
            let marker = game.entity(14).unwrap();
            assert_eq!(marker.head_yaw(game), Some(0.0));
            assert!(!marker.set_head_yaw(game, 10.0));
            game.entities
                .paintings
                .push(sunrise_sim::entities::Painting {
                    attachment_lifetime: Default::default(),
                    join: Default::default(),
                    id: 15,
                    pos: [0, 64, 0],
                    facing: 0,
                    variant: Some("minecraft:kebab".into()),
                    asset: None,
                    width: 1,
                    height: 1,
                    check_interval: 0,
                    ticks: 0,
                });
            let painting = game.entity(15).unwrap();
            assert!(!painting.teleport_to(game, [1.0, 64.0, 0.0], None));
            assert!(!painting.set_rotation(game, 30.0, 10.0));
        });
    }

    #[test]
    fn a_yaw_faces_vanillas_direction() {
        assert_eq!(super::facing(0.0), "south");
        assert_eq!(super::facing(90.0), "west");
        assert_eq!(super::facing(180.0), "north");
        assert_eq!(super::facing(-90.0), "east");
        assert_eq!(super::facing(-45.0), "south");
        assert_eq!(super::facing(-46.0), "east");
        assert_eq!(super::facing(720.0 + 170.0), "north");
    }

    #[test]
    fn positions_stay_inside_the_worlds_bounds() {
        assert!(super::in_bounds([29_999_999.0, -64.0, 0.0]));
        assert!(super::in_bounds([
            -30_000_000.0,
            -20_000_000.0,
            -30_000_000.0
        ]));
        assert!(!super::in_bounds([30_000_000.0, 64.0, 0.0]));
        assert!(!super::in_bounds([0.0, 20_000_001.0, 0.0]));
        assert!(!super::in_bounds([f64::NAN, 64.0, 0.0]));
    }
    /// Independent vanilla outcomes for spawn bounds and the yaw-to-direction conversion.
    #[test]
    fn move_boundaries_match_vanilla() {
        run_move_boundaries_match_vanilla();
    }

    pub(in crate::game::server_side) fn run_move_boundaries_match_vanilla() {
        use serde_json::Value;
        let cases = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/fixtures/native_entity_moves.jsonl"
        ));
        let expected = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/fixtures/native_entity_moves_expected.jsonl"
        ));
        let rows = |text: &str| {
            text.lines()
                .filter(|line| !line.trim().is_empty())
                .map(|line| serde_json::from_str::<Value>(line).unwrap())
                .collect::<Vec<_>>()
        };
        let (cases, expected) = (rows(cases), rows(expected));
        assert_eq!(cases.len(), expected.len());
        assert!(cases.len() >= 20);
        for (input, expected) in cases.iter().zip(&expected) {
            assert_eq!(input["name"], expected["name"]);
            let pos = std::array::from_fn(|i| input["pos"][i].as_f64().unwrap());
            let yaw = input["yaw"].as_f64().unwrap() as f32;
            assert_eq!(
                super::in_bounds(pos),
                expected["spawnable"].as_bool().unwrap(),
                "{}",
                input["name"]
            );
            assert_eq!(
                super::facing(yaw),
                expected["direction"].as_str().unwrap(),
                "{}",
                input["name"]
            );
        }
    }
}
