//! Moving and turning an entity for native server mods, through an
//! `EntityRef` (docs/modding/src/how-to/native-mods.md, "Entity and level handles", #7387):
//! teleport, collided moves, rotation, head and body yaw, facing, size and pushes. Writes move the
//! entity as `/tp` and `/rotate` do, so clients see it as they see those.
//! Reads return `None`, writes false, for a stale handle or on a client.
use super::actors::ActorRef;
use super::native_mob_refs::mob_body;
use super::transfer::{TransferCause, TransferIntent};
use super::{
    Dim,
    commands::{Target, body_by_id, body_by_id_mut, entity_key_of, entity_pitch, target_id},
    vehicle_teleport::{TeleportMotion, Transition},
};
use mod_api::{EntityRef, MoveCause, MoveWriteError};
use sunrise_core::geometry::Vec3;
use sunrise_gameplay_common::game::{
    collision_source::Mover, entity_sections::EntitySectionsGameExt1 as _, move_gate::MoveWho,
    native_entity_refs_common::store_family, resident_state::walks,
};
use sunrise_sim::store::{family::Family, key::EntityKey, occupant::ServerOccupant};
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
        lp: &mut crate::game::server_side::ServerTurn,
        entity: EntityRef,
        pos: [f64; 3],
        rotation: Option<[f32; 2]>,
    ) -> bool {
        let Some(t) = self.teleport_target(lp, entity, pos, rotation) else {
            return false;
        };
        self.teleport_to(lp, t, pos, rotation, true);
        self.teleport_stops(lp, t);
        true
    }
    /// `Entity.teleport` to `pos` in `dimension`, motion kept: at once in its own level, else a transfer made at the outer boundary with its passengers; false when refused.
    pub fn entity_teleport_to_level(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        entity: EntityRef,
        dimension: &str,
        pos: [f64; 3],
        rotation: Option<[f32; 2]>,
    ) -> bool {
        if let Some(t) = self.parked_entity_target(lp, entity) {
            return self
                .in_target_level(lp, t, |game, lp| {
                    game.entity_teleport_to_level(lp, entity, dimension, pos, rotation)
                })
                .unwrap_or(false);
        }
        let Some(t) = self.teleport_target(lp, entity, pos, rotation) else {
            return false;
        };
        let Some(dim) = Dim::try_from_id(dimension) else {
            return false;
        };
        self.teleport_to_level(lp, t, dim, pos, rotation)
    }
    /// Sends `t` to `pos` in `level`, motion kept: at once in its own level, else a raised mod transfer, or for a player the queued level teleport (true once raised; false without an actor or admissible level).
    pub fn teleport_to_level(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        t: Target,
        level: Dim,
        pos: [f64; 3],
        rotation: Option<[f32; 2]>,
    ) -> bool {
        if self.target_level(lp, t) == level {
            let motion = self.transition_motion(lp, t);
            self.teleport_to(lp, t, pos, rotation, true);
            if let Some(motion) = motion {
                self.restore_transition_motion(lp, t, motion);
            }
            return true;
        }
        if matches!(t, Target::Player | Target::Guest(_)) {
            return match self.teleport_across(
                lp,
                t,
                level,
                pos,
                rotation,
                true,
                TeleportMotion::Keep,
            ) {
                Ok(raised) => raised,
                Err(error) => {
                    log::error!("player teleport into {}: {error:?}", level.id());
                    false
                }
            };
        }
        let Some(root) = self.transfer_root(lp, t) else {
            return false;
        };
        let Some(arg) = crate::game::server_side::admission::DimArg::command(
            crate::game::server_side::admission::CommandText::new(level.id()),
        ) else {
            return false;
        };
        let dest = match self.admit_level(
            lp,
            crate::game::server_side::admission::LevelChoice::argument(
                arg,
                crate::game::server_side::admission::ArgumentUse::Teleport,
            ),
        ) {
            Ok(dest) => dest,
            Err(error) => {
                log::error!("entity teleport into {}: {error}", level.id());
                return false;
            }
        };
        let Some(to) = self.server.levels.0.lifetime_of_key(dest.key) else {
            return false;
        };
        self.request_transfer(
            lp,
            TransferIntent {
                root,
                to,
                at: Transition::to_level(
                    Vec3::new(pos[0], pos[1], pos[2]),
                    TeleportMotion::Keep,
                    rotation,
                ),
                cause: TransferCause::Mod,
            },
        );
        true
    }
    /// The exact entity actor `t` names, minted from its wire id.
    fn transfer_root(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        t: Target,
    ) -> Option<ActorRef> {
        self.mint_wire_actor(lp, target_id(t)?)
    }
    /// What a teleport of `entity` to `pos` moves, when `/tp` could place it there.
    fn teleport_target(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        entity: EntityRef,
        pos: [f64; 3],
        rotation: Option<[f32; 2]>,
    ) -> Option<Target> {
        let t = self.native_entity_target(lp, entity)?;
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
        lp: &crate::game::server_side::ServerTurn,
        entity: EntityRef,
    ) -> Result<Target, MoveWriteError> {
        if !self.common.is_logical_server() || self.common.native_lifecycle.epoch().is_none() {
            return Err(MoveWriteError::Unavailable);
        }
        self.native_entity_target(lp, entity)
            .ok_or(MoveWriteError::Stale)
    }

    /// Vanilla `Entity.canSimulateMovement` on the server: false only for a vehicle controlled
    /// by a player (`!isLocalInstanceAuthoritative()`); a server player itself is simulated
    /// on the server (`AUTHORITATIVE_SIDE_AND_SERVER`).
    fn server_can_simulate_movement(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        target: Target,
        entity: EntityRef,
    ) -> bool {
        if matches!(target, Target::Boat(_) | Target::Mob(_))
            && let Some(driver) = self.entity_controlling_passenger(lp, entity)
            && matches!(
                self.native_entity_target(lp, driver.entity()),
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
        lp: &mut crate::game::server_side::ServerTurn,
        entity: EntityRef,
        pos: [f64; 3],
    ) -> Result<(), MoveWriteError> {
        if !pos.iter().all(|v| v.is_finite()) {
            return Err(MoveWriteError::NotFinite);
        }
        let t = self.server_entity_target_for_move_write(lp, entity)?;
        let from = match t {
            Target::Player | Target::Guest(_) => None,
            _ => super::commands_server::targets::with_server_entity_projection(
                lp,
                self,
                t,
                |body| body.projected_position().components(),
            ),
        };
        let v = Vec3::new(pos[0], pos[1], pos[2]);
        match t {
            Target::Player => {
                let conn = self
                    .server
                    .players
                    .actor_conn()
                    .ok_or(MoveWriteError::Unavailable)?;
                lp.common
                    .pl
                    .player
                    .as_mut()
                    .ok_or(MoveWriteError::Unavailable)?
                    .position = v;
                lp.pl.out.silent_position = Some(pos);
                self.server
                    .lan
                    .as_ref()
                    .and_then(|host| host.hub.guest(conn))
                    .ok_or(MoveWriteError::Unavailable)?;
                self.entity_section_moved_id(lp, entity.id().get());
                self.tell_entity_sections(lp);
                return Ok(());
            }
            Target::Guest(conn) => {
                let key = self
                    .server
                    .lan
                    .as_ref()
                    .and_then(|host| host.hub.guest(conn))
                    .ok_or(MoveWriteError::Unavailable)?
                    .player;
                let mut players = crate::game::server_side::players::ServerPlayers::new(
                    &mut self.server.players,
                    &mut lp.common.pl,
                    &mut lp.pl,
                );
                players
                    .body_parts(key)
                    .ok_or(MoveWriteError::Unavailable)?
                    .body
                    .set_position(pos);
                if self.target_level(lp, t) == lp.common.lv.dim() {
                    self.entity_section_moved_id(lp, entity.id().get());
                    self.tell_entity_sections(lp);
                } else {
                    let _ = self.in_target_level(lp, t, |game, lp| {
                        game.entity_section_moved_id(lp, entity.id().get());
                        game.tell_entity_sections(lp);
                    });
                }
                return Ok(());
            }
            Target::Frame(_) | Target::Painting(_) | Target::Knot(_) | Target::DragonPart(_) => {
                return Err(MoveWriteError::Unavailable);
            }
            Target::Hook(id) => {
                let (key, _, _) = self
                    .fishing_hook_by_id(lp, id)
                    .ok_or(MoveWriteError::Stale)?;
                self.set_stored_position(lp, key, v)?;
            }
            Target::Dragon(_)
            | Target::Crystal(_)
            | Target::Cushion(_)
            | Target::Fangs(_)
            | Target::Cloud(_)
            | Target::Spawner(_)
            | Target::Bolt(_)
            | Target::Eye(_)
            | Target::Other(_) => {
                let key = self
                    .server_entity_key(lp, entity)
                    .ok_or(MoveWriteError::Stale)?;
                self.set_stored_position(lp, key, v)?;
                let bodies = &mut lp.common.lv.bodies;
                match t {
                    Target::Dragon(_) => {
                        if let Some(d) = bodies.dragons.get_mut(key) {
                            d.position = v;
                        }
                        self.common.place_dragon_parts(&mut lp.common);
                    }
                    Target::Crystal(_) => {
                        if let Some(c) = bodies.crystals.get_mut(key) {
                            c.position = v;
                        }
                    }
                    Target::Cushion(_) => {
                        if let Some(c) = bodies.cushions.get_mut(key) {
                            c.pos = [v.x.floor() as i32, v.y.floor() as i32, v.z.floor() as i32];
                        }
                    }
                    Target::Cloud(_) => {
                        if let Some(c) = bodies.clouds.get_mut(key) {
                            c.at = pos;
                        }
                    }
                    Target::Other(_) => {
                        if let Some(o) = bodies.others.get_mut(key) {
                            o.position = v;
                        }
                    }
                    _ => {}
                }
            }
            _ => {
                let (key, _) = self
                    .walked_entity(lp, entity)
                    .ok_or(MoveWriteError::Unavailable)?;
                self.set_stored_position(lp, key, v)?;
            }
        }
        if let Some(from) = from {
            self.entity_section_moved(lp, entity.id().get(), Some(from), pos);
        }
        self.entity_section_moved_id(lp, entity.id().get());
        self.tell_entity_sections(lp);
        Ok(())
    }

    /// The key and family of the entity `entity` names, when the shared entity walk covers it.
    fn walked_entity(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        entity: EntityRef,
    ) -> Option<(EntityKey, Family)> {
        let key = self.server_entity_key(lp, entity)?;
        let family = store_family(lp.common.lv.store.base(key)?.kind)?;
        walks(family).then_some((key, family))
    }

    /// Places the stored entity `key` at `to` through one journaled server edit.
    fn set_stored_position(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        to: Vec3,
    ) -> Result<(), MoveWriteError> {
        self.ensure_host_store_scope(lp);
        let Ok(pin) = self
            .server
            .levels
            .0
            .pin_lifetime(lp.common.lv.store.lifetime())
        else {
            return Err(MoveWriteError::Unavailable);
        };
        let mut edit = lp
            .common
            .lv
            .store
            .edit_server(self.server.levels.0.directory_mut(), pin);
        edit.set_position(ServerOccupant::Entity(key), to);
        edit.commit();
        Ok(())
    }

    /// Moves the entity by `delta` as `Entity.move(cause, delta)` does: collided, stepping,
    /// through the `entity_move` hook. On a server player, moves the server copy in place
    /// without sending a packet.
    pub fn entity_move_by(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        entity: EntityRef,
        delta: [f64; 3],
        cause: MoveCause,
    ) -> Result<[f64; 3], MoveWriteError> {
        if !delta.iter().all(|v| v.is_finite()) {
            return Err(MoveWriteError::NotFinite);
        }
        let t = self.server_entity_target_for_move_write(lp, entity)?;
        let mover = sunrise_sim::move_gate::mover_of(cause).ok_or(MoveWriteError::Unavailable)?;
        if cause == MoveCause::SelfMovement && !self.server_can_simulate_movement(lp, t, entity) {
            return Err(MoveWriteError::NotSimulatedHere);
        }
        if matches!(t, Target::Player | Target::Guest(_)) {
            let conn = match t {
                Target::Player => self
                    .server
                    .players
                    .actor_conn()
                    .ok_or(MoveWriteError::Unavailable)?,
                Target::Guest(conn) => conn,
                _ => return Err(MoveWriteError::Unavailable),
            };
            return self
                .in_target_level(lp, t, |game, lp| {
                    game.in_this_levels_colliders(lp, |game, lp| {
                        game.move_player_by(lp, t, conn, entity.id().get(), mover, delta)
                    })
                })
                .ok_or(MoveWriteError::Unavailable)?;
        }
        let (key, _) = self
            .walked_entity(lp, entity)
            .ok_or(MoveWriteError::Unavailable)?;
        let [x, y, z] = delta;
        let moved = self.move_listed_entity(lp, key, mover, Vec3::new(x, y, z));
        Ok(moved.components())
    }
    /// Turns the entity to `yaw` and `pitch` in degrees (`Entity.setYRot`,
    /// `setXRot`): the pitch wraps and is clamped to -90..90. False for kinds
    /// whose rotation Sunrise does not fully store, or an unavailable player.
    /// Does not teleport or dismount.
    pub(in crate::game) fn entity_set_rotation(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        entity: EntityRef,
        yaw: f32,
        pitch: f32,
    ) -> bool {
        let Some(t) = self.native_entity_target(lp, entity) else {
            return false;
        };
        if !yaw.is_finite() || !pitch.is_finite() {
            return false;
        }
        let pitch = entity_pitch(pitch);
        match t {
            Target::Player | Target::Guest(_) => {
                self.for_player(lp, t, |_g, lp| {
                    if lp.common.pl.player.is_none() {
                        return false;
                    }
                    lp.common.pl.yaw = yaw;
                    lp.common.pl.pitch = pitch;
                    true
                }) == Some(true)
            }
            Target::Mob(id) => {
                let Some(key) = entity_key_of(&lp.common.lv.store, id) else {
                    return false;
                };
                if !lp.common.lv.bodies.mobs.contains(key) {
                    return false;
                }
                if self
                    .edit_actor(lp, key, |actor| actor.set_rotation(yaw, pitch))
                    .is_none()
                {
                    return false;
                }
                self.edit_server(lp)
                    .request_sync(key, sunrise_sim::store::entity_store::SyncBits::NEEDS);
                true
            }
            Target::Other(id) => {
                let Some(key) = entity_key_of(&lp.common.lv.store, id) else {
                    return false;
                };
                if !lp.common.lv.bodies.others.contains(key) {
                    return false;
                }
                if self
                    .edit_actor(lp, key, |actor| actor.set_rotation(yaw, pitch))
                    .is_none()
                {
                    return false;
                }
                if let Some(o) = lp.common.lv.bodies.others.get_mut(key) {
                    o.yaw = yaw;
                    o.pitch = pitch;
                }
                true
            }
            Target::General(id) => {
                let Some(key) = entity_key_of(&lp.common.lv.store, id) else {
                    return false;
                };
                if !lp.common.lv.bodies.general.contains(key) {
                    return false;
                }
                if self
                    .edit_actor(lp, key, |actor| actor.set_rotation(yaw, pitch))
                    .is_none()
                {
                    return false;
                }
                if let Some(row) = lp.common.lv.bodies.general.get_mut(key) {
                    row.rotation = [yaw, pitch];
                }
                true
            }
            _ => false,
        }
    }
    /// The yaw of the entity's head (`Entity.getYHeadRot`): a mob's or a
    /// player's own, zero for the kinds without a head.
    pub(in crate::game) fn entity_head_yaw(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        entity: EntityRef,
    ) -> Option<f32> {
        let t = self.native_entity_target(lp, entity)?;
        if let Some(g) = self
            .native_target_conn(lp, t)
            .and_then(|conn| self.command_guest_read(lp, conn))
        {
            return Some(g.body.presence.head_yaw);
        }
        match t {
            Target::Mob(id) => Some(mob_body(lp, id)?.head_yaw),
            Target::Stand(id) => Some(
                body_by_id(&lp.common.lv.store, &lp.common.lv.bodies.armor_stands, id)?.head_yaw,
            ),
            _ => Some(0.0),
        }
    }
    /// `LivingEntity.yBodyRot`: the living entity's authoritative body on a server.
    pub(in crate::game) fn entity_body_yaw(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        entity: EntityRef,
    ) -> Option<f32> {
        match self.native_entity_target(lp, entity)? {
            Target::Mob(id) => Some(mob_body(lp, id)?.body_yaw),
            Target::Stand(id) => Some(
                body_by_id(&lp.common.lv.store, &lp.common.lv.bodies.armor_stands, id)?.body_yaw,
            ),
            Target::Dragon(id) => {
                Some(body_by_id(&lp.common.lv.store, &lp.common.lv.bodies.dragons, id)?.body_yaw)
            }
            t @ (Target::Player | Target::Guest(_)) => {
                Some(self.native_player_body(lp, t)?.body_yaw)
            }
            _ => None,
        }
    }

    /// `LivingEntity.setYBodyRot`, including the vanilla subclass overrides.
    pub(in crate::game) fn entity_set_body_yaw(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        entity: EntityRef,
        yaw: f32,
    ) -> Result<bool, mod_api::LevelWriteError> {
        Ok(match self.native_entity_target(lp, entity) {
            Some(Target::Mob(id)) => {
                let Some(key) = entity_key_of(&lp.common.lv.store, id) else {
                    return Ok(false);
                };
                let Some(species) = lp.common.lv.bodies.mobs.get(key).map(|m| m.species()) else {
                    return Ok(false);
                };
                use sunrise_sim::mobs::Species;
                // Silverfish and endermites also call Entity.setYRot, which rejects non-finite yaw.
                let set_yaw =
                    matches!(species, Species::Silverfish | Species::Endermite) && yaw.is_finite();
                if set_yaw {
                    let _ = self.edit_actor(lp, key, |actor| {
                        let pitch = actor.base().pitch;
                        actor.set_rotation(yaw, pitch);
                    });
                }
                let Some(m) = lp.common.lv.bodies.mobs.get_mut(key) else {
                    return Ok(false);
                };
                m.body_yaw = yaw;
                true
            }
            Some(Target::Stand(id)) => {
                let lv = &mut lp.common.lv;
                let Some(a) = body_by_id_mut(&lv.store, &mut lv.bodies.armor_stands, id) else {
                    return Ok(false);
                };
                a.previous_yaw = yaw;
                a.previous_body_yaw = yaw;
                a.head_yaw = yaw;
                a.previous_head_yaw = yaw;
                true
            }
            Some(Target::Dragon(id)) => {
                let lv = &mut lp.common.lv;
                body_by_id_mut(&lv.store, &mut lv.bodies.dragons, id).is_some_and(|d| {
                    d.body_yaw = yaw;
                    true
                })
            }
            Some(t @ (Target::Player | Target::Guest(_))) => {
                self.native_player_body_mut(lp, t).is_some_and(|p| {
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
    pub fn entity_set_head_yaw(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        entity: EntityRef,
        yaw: f32,
    ) -> bool {
        if !yaw.is_finite() {
            return false;
        }
        match self.native_entity_target(lp, entity) {
            Some(Target::Mob(id)) => {
                let Some(key) = entity_key_of(&lp.common.lv.store, id) else {
                    return false;
                };
                let Some(m) = lp.common.lv.bodies.mobs.get_mut(key) else {
                    return false;
                };
                m.head_yaw = yaw;
                self.edit_server(lp)
                    .request_sync(key, sunrise_sim::store::entity_store::SyncBits::NEEDS);
                true
            }
            Some(t @ (Target::Player | Target::Guest(_))) => {
                let conn = match t {
                    Target::Player => self.server.players.actor_conn(),
                    Target::Guest(conn) => Some(conn),
                    _ => None,
                };
                conn.and_then(|conn| {
                    let key = self.server.lan.as_ref()?.hub.guest(conn)?.player;
                    let mut players = crate::game::server_side::players::ServerPlayers::new(
                        &mut self.server.players,
                        &mut lp.common.pl,
                        &mut lp.pl,
                    );
                    let parts = players.body_parts(key)?;
                    parts.presence.head_yaw = yaw;
                    Some(())
                })
                .is_some()
            }
            _ => false,
        }
    }
    /// The horizontal direction the entity faces (`Entity.getDirection`):
    /// `north`, `south`, `east` or `west`.
    pub(in crate::game) fn entity_direction(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        entity: EntityRef,
    ) -> Option<&'static str> {
        let t = self.native_entity_target(lp, entity)?;
        Some(facing(self.target_rotation(lp, t)[0]))
    }
    /// The entity's width and height (`Entity.getBbWidth`, `getBbHeight`):
    /// its box's, so a baby's or a scaled entity's own.
    pub(in crate::game) fn entity_dimensions(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        entity: EntityRef,
    ) -> Option<[f64; 2]> {
        let [min, max] = self.entity_bounding_box(lp, entity)?;
        Some([max[0] - min[0], max[1] - min[1]])
    }
    /// Adds `delta` to the entity's velocity (`Entity.push(double, double, double)`) and marks
    /// `needsSync` so tracking players receive `ClientboundSetEntityMotionPacket`. For a server
    /// player, trackers are told and the pushed player's own client is not.
    pub fn entity_push(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        entity: EntityRef,
        delta: [f64; 3],
    ) -> Result<(), MoveWriteError> {
        if !delta.iter().all(|v| v.is_finite()) {
            return Err(MoveWriteError::NotFinite);
        }
        let target = self.server_entity_target_for_move_write(lp, entity)?;
        let [x, y, z] = delta;
        let add = Vec3::new(x, y, z);
        if matches!(target, Target::Player | Target::Guest(_)) {
            let (_, motion) = self
                .player_motion_mut(lp, target)
                .ok_or(MoveWriteError::Unavailable)?;
            let next = motion.velocity.add_vector(add);
            if !next.is_finite() {
                return Err(MoveWriteError::NotFinite);
            }
            motion.velocity = next;
            motion.request_sync(sunrise_sim::store::entity_store::SyncBits::NEEDS);
            return Ok(());
        }
        let (key, _family) = self
            .walked_entity(lp, entity)
            .ok_or(MoveWriteError::Unavailable)?;
        let velocity = lp
            .common
            .lv
            .store
            .base(key)
            .ok_or(MoveWriteError::Unavailable)?
            .velocity;
        let next = velocity.add_vector(add);
        if !next.is_finite() {
            return Err(MoveWriteError::NotFinite);
        }
        self.edit_actor(lp, key, |actor| actor.set_velocity(next))
            .ok_or(MoveWriteError::Unavailable)?;
        self.edit_server(lp)
            .request_sync(key, sunrise_sim::store::entity_store::SyncBits::NEEDS);
        Ok(())
    }

    /// Marks `Entity.syncVelocity` so the next tracking tick sends
    /// `ClientboundSetEntityMotionPacket` to every player tracking this entity and (for a
    /// server player) to the player's own client.
    pub fn entity_sync_velocity(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        entity: EntityRef,
    ) -> Result<(), MoveWriteError> {
        let target = self.server_entity_target_for_move_write(lp, entity)?;
        if matches!(target, Target::Player | Target::Guest(_)) {
            let (_, motion) = self
                .player_motion_mut(lp, target)
                .ok_or(MoveWriteError::Unavailable)?;
            motion.request_sync(sunrise_sim::store::entity_store::SyncBits::VELOCITY);
            return Ok(());
        }
        if let Some(key) = entity_key_of(&lp.common.lv.store, entity.id().get()) {
            self.edit_server(lp)
                .request_sync(key, sunrise_sim::store::entity_store::SyncBits::VELOCITY);
        }
        Ok(())
    }
    /// Update the resolved player's body, in place for its own turn or in its guest record.
    /// The resolver already excludes suspended players. Send to the owning client only.
    pub(in crate::game::server_side) fn write_player_velocity(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        target: Target,
        change: impl FnOnce(Vec3) -> Option<Vec3>,
    ) -> bool {
        let Some((conn, motion)) = self.player_motion_mut(lp, target) else {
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
        lp: &mut crate::game::server_side::ServerTurn,
        target: Target,
        random: sunrise_core::random::EntityRandom,
    ) {
        if let Some((_, motion)) = self.player_motion_mut(lp, target) {
            motion.random = random;
        }
    }

    /// The body of the acting player or a guest, with its connection, during or outside a turn.
    pub(in crate::game::server_side) fn player_motion_mut<'a>(
        &'a mut self,
        lp: &'a mut crate::game::server_side::ServerTurn,
        target: Target,
    ) -> Option<(u32, &'a mut sunrise_sim::motion::PlayerMotion)> {
        let conn = match target {
            Target::Player => self.server.players.actor_conn(),
            Target::Guest(conn) => Some(conn),
            _ => None,
        }?;
        let key = self.server.lan.as_ref()?.hub.guest(conn)?.player;
        let motion = if target == Target::Player {
            lp.common.pl.player.as_deref_mut()
        } else {
            self.server
                .players
                .get_mut(key)?
                .common
                .player
                .as_deref_mut()
        }?;
        Some((conn, motion))
    }

    /// Moves a server player's copy in place by `delta` through the level (`Entity.move`) after
    /// the `entity_move` hook has heard it, without sending a packet.
    fn move_player_by(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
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
        let gate = self.entity_move(lp, who, mover, Vec3::new(delta[0], delta[1], delta[2]));
        if gate.skipped() {
            return Ok([0.0; 3]);
        }
        let delta = gate.delta().components();
        if !delta.iter().all(|v| v.is_finite()) {
            return Err(MoveWriteError::NotFinite);
        }
        let (from, spectator, key) = {
            let host = self
                .server
                .lan
                .as_ref()
                .ok_or(MoveWriteError::Unavailable)?;
            let guest = host.hub.guest(conn).ok_or(MoveWriteError::Stale)?;
            let players = crate::game::server_side::players::ServerPlayersRef::new(
                &self.server.players,
                &lp.common.pl,
                &lp.pl,
            );
            let spectator = sunrise_sim::lan::PlayerRecords::mode_view(&players, guest.player)
                .ok_or(MoveWriteError::Stale)?
                .spectator();
            let from = if acting {
                lp.common
                    .pl
                    .player
                    .as_ref()
                    .ok_or(MoveWriteError::Unavailable)?
                    .position
                    .components()
            } else {
                players
                    .body_view(guest.player)
                    .ok_or(MoveWriteError::Stale)?
                    .body
                    .position()
            };
            (from, spectator, guest.player)
        };
        let delta = if !spectator && mover == MoverType::Piston {
            let time = self.level_data.game_time;
            let (_, motion) = self
                .player_motion_mut(lp, t)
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
            let entities = self.entity_collisions(lp, Mover::PlayerAt { feet_y: from[1] });
            let players = crate::game::server_side::players::ServerPlayers::new(
                &mut self.server.players,
                &mut lp.common.pl,
                &mut lp.pl,
            );
            self.server
                .lan
                .as_ref()
                .ok_or(MoveWriteError::Unavailable)?
                .hub
                .settle_conn(
                    conn,
                    from,
                    to,
                    &lp.common.lv.world,
                    self.common.collision,
                    lp.common.lv.border.geometry(),
                    &entities,
                    &players,
                )
                .ok_or(MoveWriteError::Unavailable)?
        };
        let target = Vec3::new(reached[0], reached[1], reached[2]);
        if acting {
            lp.common
                .pl
                .player
                .as_mut()
                .ok_or(MoveWriteError::Unavailable)?
                .position = target;
            lp.pl.out.silent_position = Some(reached);
        } else {
            let mut players = crate::game::server_side::players::ServerPlayers::new(
                &mut self.server.players,
                &mut lp.common.pl,
                &mut lp.pl,
            );
            players
                .body_parts(key)
                .ok_or(MoveWriteError::Unavailable)?
                .body
                .set_position(reached);
        }
        self.entity_section_moved_id(lp, entity_id);
        self.tell_entity_sections(lp);
        Ok([
            reached[0] - from[0],
            reached[1] - from[1],
            reached[2] - from[2],
        ])
    }
}

use sunrise_gameplay_common::game::collision_source::CollisionSourceGameExt1 as _;
use sunrise_sim::lan::PlayerBodies as _;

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
            game.with_turn(|game, lp| {
                prepare_entity_ticking_neighborhood(game, lp, ChunkPos::new(0, 0));
                let level = mod_api::LevelRef::new(
                    game.common.native_lifecycle.epoch().unwrap(),
                    lp.common.lv.dim().key(),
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
                    let summon = |game: &mut crate::game::ServerGame<'_>,
                                  lp: &mut crate::game::server_side::ServerTurn,
                                  rank,
                                  y| {
                        let nbt = format!("{{UUID:[I;0,0,{case},{rank}]}}");
                        let target = game
                            .summon_with_nbt(lp, &kind, [4.0, y, 4.0], &nbt)
                            .unwrap()
                            .unwrap();
                        sunrise_gameplay_common::game::commands_common::target_id(target).unwrap()
                    };
                    let a = summon(game, lp, 1, 62.0);
                    let a = game.entity(lp, a).unwrap();
                    if !late_arrival {
                        summon(game, lp, 2, 66.0);
                    }
                    if query_first {
                        game.level_entities_in(lp, level, [0.0, 48.0, 0.0], [16.0, 80.0, 16.0])
                            .unwrap();
                    }
                    game.entity_set_pos(lp, a, [4.0, 66.0, 4.0]).unwrap();
                    if late_arrival {
                        summon(game, lp, 2, 66.0);
                    }
                    let (columns, _) = game.snapshot_entity_chunks(
                        lp,
                        &[(0, 0)].into_iter().collect(),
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
            })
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
            game.with_turn(|game, lp| {
                prepare_entity_ticking_neighborhood(game, lp, ChunkPos::new(0, 0));
                for kind in [
                    "minecraft:armor_stand",
                    "minecraft:pig",
                    "minecraft:oak_boat",
                    "minecraft:minecart",
                ] {
                    let source = game
                        .summon_with_nbt(lp, kind, [4.0, 62.0, 4.0], "{}")
                        .unwrap()
                        .unwrap();
                    let source = game
                        .entity(
                            lp,
                            sunrise_gameplay_common::game::commands_common::target_id(source)
                                .unwrap(),
                        )
                        .unwrap();
                    let destination = game
                        .summon_with_nbt(lp, kind, [8.0, 66.0, 8.0], "{}")
                        .unwrap()
                        .unwrap();
                    let destination =
                        sunrise_gameplay_common::game::commands_common::target_id(destination)
                            .unwrap();
                    assert_eq!(
                        game.entity_move_by(lp, source, [0.0, 4.0, 0.0], MoveCause::SelfMovement)
                            .unwrap(),
                        [0.0, 4.0, 0.0]
                    );
                    let store = &lp.common.lv.store;
                    let seat = |id: u32| {
                        let key = sunrise_gameplay_common::game::commands_common::entity_key_of(
                            store, id,
                        )?;
                        store
                            .sections()
                            .section_of(sunrise_sim::store::occupant::ServerOccupant::Entity(key))
                    };
                    let (moved, resting) =
                        (seat(source.id().get()).unwrap(), seat(destination).unwrap());
                    assert_eq!(moved.section, resting.section, "{kind}");
                    assert!(moved.at > resting.at, "{kind}");
                }
            })
        });
    }

    #[test]
    #[ignore = "daily"]
    fn moves_and_pushes_a_live_mob() {
        use crate::game::native_entity_refs::tests::{fixture_resident_column, with_game};
        use sunrise_core::geometry::{Aabb, Vec3};
        use sunrise_gameplay_common::game::SideGame as _;
        use sunrise_sim::mobs::Mob;
        use sunrise_sim::store::{
            base::{DEFAULT_MAX_AIR, EntityBase},
            cold::ColdBase,
            entity_store::FamilyBody,
        };

        fn admit(
            game: &mut crate::game::ServerGame<'_>,
            lp: &mut crate::game::server_side::ServerTurn,
            kind: &str,
            insert: impl FnOnce(
                &mut sunrise_gameplay_common::game::resident_state::LevelBodies,
                sunrise_sim::store::key::EntityKey,
            ),
        ) -> u32 {
            let id = game.take_entity_id();
            let kind = mod_api::__private::resolved_entity_type_key(kind).unwrap();
            let base = EntityBase::new(
                mod_api::EntityId::new(id).unwrap(),
                kind,
                [0, 0, 0, id as i32],
                Vec3::ZERO,
                DEFAULT_MAX_AIR,
            );
            let bounds = Aabb::new(Vec3::ZERO, Vec3::new(1.0, 1.0, 1.0));
            crate::game::server_side::entity_io::admit_loaded_body(
                game,
                lp,
                base,
                ColdBase::new(),
                bounds,
                FamilyBody::for_kind(kind),
                &[],
                true,
                insert,
            )
            .unwrap();
            id
        }

        with_game(|game| {
            game.with_turn(|game, lp| {
                let kind = game
                    .res
                    .mob_types()
                    .get("minecraft:zombie")
                    .unwrap()
                    .clone();
                let mut mob = Mob::new(kind, 0.0);
                mob.ai.nav.path = Some(sunrise_sim::mobs::path::Path {
                    nodes: Vec::new(),
                    next: 0,
                    target: [1, 64, 1],
                    dist_to_target: 0.0,
                    reached: true,
                });
                mob.extra.passenger = true;
                let mob_id = game.take_entity_id();
                let mut base = EntityBase::new(
                    mod_api::EntityId::new(mob_id).unwrap(),
                    mob.kind.type_key,
                    [0, 0, 0, mob_id as i32],
                    Vec3::ZERO,
                    DEFAULT_MAX_AIR,
                );
                base.velocity.y = -2.0;
                base.fall_distance = 5.0;
                fixture_resident_column(&mut lp.common.lv.world, (0, 0));
                let mob_key = game.admit_new_mob(lp, base, ColdBase::new(), mob);
                let vehicle_mob = Mob::new(
                    game.res.mob_types().get("minecraft:pig").unwrap().clone(),
                    0.0,
                );
                let vehicle_id = game.take_entity_id();
                let vehicle_base = EntityBase::new(
                    mod_api::EntityId::new(vehicle_id).unwrap(),
                    vehicle_mob.kind.type_key,
                    [0, 0, 0, vehicle_id as i32],
                    Vec3::ZERO,
                    DEFAULT_MAX_AIR,
                );
                game.admit_new_mob(lp, vehicle_base, ColdBase::new(), vehicle_mob);
                let rider_actor = game.mint_wire_actor(lp, mob_id).unwrap();
                let vehicle_actor = game.mint_wire_actor(lp, vehicle_id).unwrap();
                game.start_riding_actor(
                    lp,
                    rider_actor,
                    vehicle_actor,
                    true,
                    crate::game::server_side::ride_transitions::RideCause::Load,
                )
                .unwrap();
                assert_eq!(game.seated_passenger_vehicle(lp, mob_id), Some(vehicle_id));
                let entity = game.entity(lp, mob_id).unwrap();
                fixture_resident_column(&mut lp.common.lv.world, (0, -1));
                assert!(entity.teleport_to(
                    &mut game.at(lp),
                    [5.0, 70.0, -3.0],
                    Some([90.0, 120.0])
                ));
                let mob = lp.common.lv.bodies.mobs.get(mob_key).unwrap();
                assert!(mob.ai.nav.path.is_none());
                assert!(!mob.extra.passenger);
                assert_eq!(game.seated_passenger_vehicle(lp, mob_id), None);
                let base = lp.common.lv.store.base(mob_key).unwrap();
                assert_eq!(base.fall_distance, 5.0);
                assert_eq!(base.velocity.y, 0.0);
                assert_eq!(entity.position(&game.at_ref(lp)), Some([5.0, 70.0, -3.0]));
                assert_eq!(entity.rotation(&game.at_ref(lp)), Some([90.0, 90.0]));
                assert_eq!(entity.head_yaw(&game.at_ref(lp)), Some(90.0));
                let before = entity.delta_movement(&game.at_ref(lp)).unwrap();
                assert!(entity.set_rotation(&mut game.at(lp), 15.0, 360.0));
                assert_eq!(entity.rotation(&game.at_ref(lp)), Some([15.0, 0.0]));
                assert_eq!(entity.head_yaw(&game.at_ref(lp)), Some(90.0));
                assert_eq!(entity.position(&game.at_ref(lp)), Some([5.0, 70.0, -3.0]));
                assert_eq!(entity.delta_movement(&game.at_ref(lp)), Some(before));
                assert!(entity.teleport_to(
                    &mut game.at(lp),
                    [5.0, 70.0, -3.0],
                    Some([0.0, 450.0])
                ));
                assert_eq!(entity.rotation(&game.at_ref(lp)), Some([0.0, 90.0]));
                assert_eq!(entity.push(&mut game.at(lp), [1.0, 2.0, -1.0]), Ok(()));
                assert_eq!(
                    entity.delta_movement(&game.at_ref(lp)),
                    Some([before[0] + 1.0, before[1] + 2.0, before[2] - 1.0])
                );
                assert!(!entity.teleport_to(&mut game.at(lp), [f64::NAN, 0.0, 0.0], None));
                assert_eq!(
                    entity.push(&mut game.at(lp), [0.0, f64::INFINITY, 0.0]),
                    Err(mod_api::MoveWriteError::NotFinite)
                );
                let stand_id = admit(game, lp, "minecraft:armor_stand", |bodies, key| {
                    bodies
                        .armor_stands
                        .insert(key, sunrise_sim::entities::ArmorStand::new(Vec3::ZERO, 0.0));
                });
                let stand = game.entity(lp, stand_id).unwrap();
                assert!(!stand.set_rotation(&mut game.at(lp), 30.0, 10.0));
                let marker_id = admit(game, lp, "minecraft:marker", |bodies, key| {
                    bodies.others.insert(
                        key,
                        super::super::commands::OtherEntity {
                            size_answer: None,
                            attachment_lifetime: Default::default(),
                            knot_check: None,
                            interaction: None,
                            id: 0,
                            kind: "minecraft:marker".into(),
                            position: Vec3::ZERO,
                            yaw: 60.0,
                            pitch: 0.0,
                        },
                    );
                });
                let marker = game.entity(lp, marker_id).unwrap();
                assert_eq!(marker.head_yaw(&game.at_ref(lp)), Some(0.0));
                assert!(!marker.set_head_yaw(&mut game.at(lp), 10.0));
                let painting_id = admit(game, lp, "minecraft:painting", |bodies, key| {
                    bodies.paintings.insert(
                        key,
                        sunrise_sim::entities::Painting {
                            attachment_lifetime: Default::default(),
                            pos: [0, 64, 0],
                            facing: 0,
                            variant: Some("minecraft:kebab".into()),
                            asset: None,
                            width: 1,
                            height: 1,
                            check_interval: 0,
                            ticks: 0,
                        },
                    );
                });
                let painting = game.entity(lp, painting_id).unwrap();
                assert!(!painting.teleport_to(&mut game.at(lp), [1.0, 64.0, 0.0], None));
                assert!(!painting.set_rotation(&mut game.at(lp), 30.0, 10.0));
            })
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
                .filter(|line| !sunrise_core::java_string::java_trim(line).is_empty())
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
