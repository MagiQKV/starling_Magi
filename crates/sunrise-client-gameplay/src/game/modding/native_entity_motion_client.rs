use super::entity::{Entity as _, EntityHandle, with_entity, with_entity_mut};
use mod_api::{EntityReadError, EntityRef, MoveCause, MoveWriteError};
use sunrise_core::geometry::Vec3;
use sunrise_gameplay_common::game::commands_common::Target;
use sunrise_gameplay_common::game::entity::{
    DragonPartRef, EntityProjection as _, with_common_entity_projection,
};
use sunrise_gameplay_common::game::entity_sections::EntitySectionsGameExt1 as _;
use sunrise_gameplay_common::game::native_entity_motion_values::corners;
use sunrise_gameplay_common::game::piston_push::{
    MoveWho, PistonPushGameExt1 as _, pushed_movement,
};
use sunrise_level::collisions::SceneCollisions;
use sunrise_sim::motion::{BodyCollision, BodyMotion, player_context};
use sunrise_world::{entity_move::MoverType, move_gate::MoveGate};

impl crate::game::ClientGame<'_> {
    fn client_walk_entity(&self, id: u32) -> Option<EntityHandle> {
        if let Some(i) = self
            .common
            .entities
            .mobs
            .iter()
            .position(|e| e.core.id == id && !e.removed)
        {
            return Some(EntityHandle::Mob(i));
        }
        if let Some(i) = self
            .common
            .entities
            .dropped
            .iter()
            .position(|e| e.core.id == id)
        {
            return Some(EntityHandle::Item(i));
        }
        if let Some(i) = self
            .common
            .entities
            .boats
            .iter()
            .position(|e| e.core.id == id)
        {
            return Some(EntityHandle::Boat(i));
        }
        if let Some(i) = self
            .common
            .entities
            .carts
            .iter()
            .position(|e| e.core.id == id)
        {
            return Some(EntityHandle::Cart(i));
        }
        if let Some(i) = self
            .common
            .entities
            .armor_stands
            .iter()
            .position(|e| e.core.id == id)
        {
            return Some(EntityHandle::ArmorStand(i));
        }
        if let Some(i) = self
            .common
            .entities
            .tnts
            .iter()
            .position(|e| e.core.id == id)
        {
            return Some(EntityHandle::Tnt(i));
        }
        if let Some(i) = self
            .common
            .entities
            .falling
            .iter()
            .position(|e| e.core.id == id)
        {
            return Some(EntityHandle::Falling(i));
        }
        if let Some(i) = self
            .common
            .entities
            .orbs
            .iter()
            .position(|e| e.core.id == id)
        {
            return Some(EntityHandle::Orb(i));
        }
        if let Some(i) = self
            .common
            .entities
            .projectiles
            .iter()
            .position(|e| e.core.id == id)
        {
            return Some(EntityHandle::Projectile(i));
        }
        if let Some(i) = self
            .common
            .entities
            .rockets
            .iter()
            .position(|e| e.core.id == id)
        {
            return Some(EntityHandle::Rocket(i));
        }
        if let Some(i) = self
            .common
            .entities
            .tridents
            .iter()
            .position(|e| e.core.id == id)
        {
            return Some(EntityHandle::Trident(i));
        }
        self.common
            .entities
            .general
            .rows
            .iter()
            .position(|e| e.core.id == id)
            .map(EntityHandle::General)
    }

    fn client_move_write_context(&self, entity: EntityRef) -> Result<(bool, i32), MoveWriteError> {
        if self.common.is_logical_server() {
            return Err(MoveWriteError::Unavailable);
        }
        let (remote, id) = match self.native_client_entity_context(entity) {
            Ok(ctx) => ctx,
            Err(EntityReadError::Stale) => return Err(MoveWriteError::Stale),
            Err(_) => return Err(MoveWriteError::Unavailable),
        };
        Ok((id == remote.entity_id, id))
    }

    fn client_entity_exists(&self, id: i32, uid: u32) -> bool {
        self.client_walk_entity(uid).is_some()
            || self
                .client
                .remote
                .as_ref()
                .is_some_and(|r| r.tracked_entity(id).is_some() || r.general.rows.contains_key(&id))
            || self
                .common
                .entities
                .dragon
                .as_ref()
                .is_some_and(|d| d.id == uid)
            || self.resident_dragon_part(uid).is_some()
            || self.common.entities.crystals.iter().any(|c| c.id == uid)
            || self.common.entities.cushions.iter().any(|c| c.id == uid)
            || self.common.entities.item_frames.iter().any(|f| f.id == uid)
            || self.common.entities.paintings.iter().any(|p| p.id == uid)
            || self.common.entities.fangs.list.iter().any(|f| f.id == uid)
            || self.common.entities.bolts.iter().any(|b| b.id == uid)
            || self
                .common
                .entities
                .breath_clouds
                .iter()
                .any(|c| c.id == uid)
            || self
                .common
                .entities
                .ominous_spawners
                .iter()
                .any(|s| s.id == uid)
            || self.common.hook.as_ref().is_some_and(|h| h.id() == uid)
            || self.client.remote_hooks.iter().any(|h| h.id() == uid)
            || self.common.potions.has_thrown(uid)
            || self.client.interactions.contains_key(&id)
    }

    /// Client arm of [`EntityRef::set_pos`]: places the local player or any tracked client
    /// entity at `pos` in place without sending a packet.
    pub fn entity_set_pos(
        &mut self,
        entity: EntityRef,
        pos: [f64; 3],
    ) -> Result<(), MoveWriteError> {
        if !pos.iter().all(|v| v.is_finite()) {
            return Err(MoveWriteError::NotFinite);
        }
        let (is_local, id) = self.client_move_write_context(entity)?;
        let uid = entity.id();
        let v = Vec3::new(pos[0], pos[1], pos[2]);
        if is_local {
            let player = self
                .common
                .player
                .as_mut()
                .ok_or(MoveWriteError::Unavailable)?;
            let from = player.position;
            player.position = v;
            self.remote_entity_section_step(uid, from, v);
            return Ok(());
        }
        if self.resident_dragon_part(uid).is_some()
            || self.common.entities.item_frames.iter().any(|f| f.id == uid)
            || self.common.entities.paintings.iter().any(|p| p.id == uid)
        {
            return Err(MoveWriteError::Unavailable);
        }
        let mut updated = false;
        if let Some(remote) = self.client.remote.as_mut() {
            if let Some(tracked) = remote.entities.get_mut(&id) {
                tracked.position = pos;
                updated = true;
            }
            if let Some(row) = remote.general.rows.get_mut(&id) {
                row.position = pos;
                updated = true;
            }
            if let Some(pending) = remote.pending_items.get_mut(&id) {
                pending.position = pos;
                updated = true;
            }
        }
        if let Some(handle) = self.client_walk_entity(uid) {
            match handle {
                EntityHandle::Mob(i)
                    if self.common.entities.mobs[i].species()
                        == sunrise_sim::mobs::Species::Shulker =>
                {
                    sunrise_sim::mobs::shulker::client_set_pos(
                        &mut self.common.entities.mobs[i],
                        pos[0],
                        pos[1],
                        pos[2],
                    );
                }
                _ => with_entity_mut!(self.common, handle, e => *e.position_mut() = v),
            }
            updated = true;
        } else if let Some(d) = self.common.entities.dragon.as_mut().filter(|d| d.id == uid) {
            d.position = v;
            self.common.place_dragon_parts();
            updated = true;
        } else if let Some(c) = self
            .common
            .entities
            .crystals
            .iter_mut()
            .find(|c| c.id == uid)
        {
            c.position = v;
            updated = true;
        } else if let Some(c) = self
            .common
            .entities
            .cushions
            .iter_mut()
            .find(|c| c.id == uid)
        {
            c.position = v;
            c.pos = [v.x.floor() as i32, v.y.floor() as i32, v.z.floor() as i32];
            updated = true;
        } else if let Some(i) = self
            .common
            .entities
            .fangs
            .list
            .iter()
            .position(|f| f.id == uid)
        {
            self.common.entities.fangs.list.update(i, |f| f.pos = pos);
            updated = true;
        } else if let Some(i) = self.common.entities.bolts.iter().position(|b| b.id == uid) {
            self.common.entities.bolts.update(i, |b| b.at = pos);
            updated = true;
        } else if let Some(i) = self
            .common
            .entities
            .breath_clouds
            .iter()
            .position(|c| c.id == uid)
        {
            self.common.entities.breath_clouds.update(i, |c| c.at = pos);
            updated = true;
        } else if let Some(i) = self
            .common
            .entities
            .ominous_spawners
            .iter()
            .position(|s| s.id == uid)
        {
            self.common
                .entities
                .ominous_spawners
                .update(i, |s| s.position = pos);
            updated = true;
        } else if let Some(h) = self.common.hook.as_mut().filter(|h| h.id() == uid) {
            h.position = v;
            updated = true;
        } else if let Some(h) = self.client.remote_hooks.iter_mut().find(|h| h.id == uid) {
            h.position = v;
            updated = true;
        } else if let Some(inter) = self.client.interactions.get_mut(&id) {
            inter.position = v;
            updated = true;
        } else if crate::game::client_side::potions::move_remote_thrown(
            &mut self.common.potions,
            uid,
            v,
        ) {
            updated = true;
        } else if self.side_has_remote_text_display(id) {
            self.move_remote_text_display_opt(id, Some(pos), None);
            updated = true;
        }
        if !updated {
            return Err(MoveWriteError::Stale);
        }
        self.entity_section_moved_id(uid);
        Ok(())
    }

    /// Client arm of [`EntityRef::move_by`]: enforces vanilla's `Entity.canSimulateMovement`
    /// check only when `cause == MoveCause::SelfMovement`, and runs collided movement without
    /// sending a packet.
    pub fn entity_move_by(
        &mut self,
        entity: EntityRef,
        delta: [f64; 3],
        cause: MoveCause,
    ) -> Result<[f64; 3], MoveWriteError> {
        if !delta.iter().all(|v| v.is_finite()) {
            return Err(MoveWriteError::NotFinite);
        }
        let mover = sunrise_sim::move_gate::mover_of(cause).ok_or(MoveWriteError::Unavailable)?;
        let (is_local, id) = self.client_move_write_context(entity)?;
        let uid = entity.id();
        let [x, y, z] = delta;
        if is_local {
            if self.common.player.is_none() {
                return Err(MoveWriteError::Unavailable);
            }
            return self
                .client_in_this_levels_colliders(|game| {
                    game.move_local_player(mover, Vec3::new(x, y, z), false)
                })
                .map_err(|_| MoveWriteError::Unavailable)?
                .map(Vec3::components)
                .ok_or(MoveWriteError::Unavailable);
        }
        if !self.client_entity_exists(id, uid) {
            return Err(MoveWriteError::Stale);
        }
        if cause == MoveCause::SelfMovement && !self.client_can_simulate_movement(uid) {
            return Err(MoveWriteError::NotSimulatedHere);
        }
        let handle = self
            .client_walk_entity(uid)
            .ok_or(MoveWriteError::Unavailable)?;
        self.client_in_this_levels_colliders(|game| {
            game.client_move_listed_entity(handle, id, uid, mover, Vec3::new(x, y, z))
        })
    }

    fn client_move_listed_entity(
        &mut self,
        handle: EntityHandle,
        id: i32,
        uid: u32,
        mover: MoverType,
        delta: Vec3,
    ) -> Result<[f64; 3], MoveWriteError> {
        let target = MoveWho::Entity(handle);
        let from = with_entity!(self.common, handle, e => e.position());
        let body = self.common.listed_body(handle, None);
        let mut gate = MoveGate::new();
        if self.common.pushed_no_physics(target) {
            with_entity_mut!(self.common, handle, e => e.move_entity(&mut gate, delta));
            let after = with_entity!(self.common, handle, e => e.position());
            if let Some(tracked) = self
                .client
                .remote
                .as_mut()
                .and_then(|r| r.entities.get_mut(&id))
            {
                tracked.position = after.components();
            }
            self.entity_section_moved_id(uid);
            return Ok(after.subtract(from).components());
        }
        let wanted = if mover == MoverType::Piston {
            self.common
                .limit_listed_piston(handle, delta)
                .unwrap_or(Vec3::ZERO)
        } else {
            delta
        };
        if wanted == Vec3::ZERO {
            return Ok([0.0; 3]);
        }
        let entities = self.pushed_entity_colliders(target);
        let living = self.pushed_living_collision(target);
        let moved = pushed_movement(
            &mut gate,
            SceneCollisions {
                world: &self.common.world,
                binding: self.common.collision,
                subject: living.as_ref().map(|(_, s)| *s),
            },
            self.common.border.geometry(),
            [body.position.x, body.position.z],
            body.bounds,
            wanted,
            body.step_height,
            body.on_ground,
            living.as_ref().map(|(c, _)| *c),
            &entities,
        )
        .map_err(|_| MoveWriteError::Unavailable)?;
        let placed = moved.length_squared() > 1.0e-7
            || wanted.length_squared() - moved.length_squared() < 1.0e-7;
        if placed {
            with_entity_mut!(self.common, handle, e => e.move_entity(&mut gate, moved));
        }
        let after = with_entity!(self.common, handle, e => e.position());
        if placed
            && let Some(tracked) = self
                .client
                .remote
                .as_mut()
                .and_then(|r| r.entities.get_mut(&id))
        {
            tracked.position = after.components();
        }
        let authoritative = self.client_can_simulate_movement(uid);
        with_entity_mut!(self.common, handle, e => {
            let (at, bounds, entity_id) = (e.position(), e.bounds(), e.id());
            let context = BodyMotion::entity_context(entity_id, at);
            if let Some(ground) = e.ground_state_mut() {
                let motion = BodyMotion {
                    world: &self.common.world,
                    collision: self.common.collision,
                    facts: self.common.res.facts(),
                    blocks: Some(&self.common.res.motion().blocks),
                    context: &self.common.loop_context,
                    side: None,
                };
                motion.record_move(
                    BodyCollision {
                        footprint: (at, bounds),
                        movement: (wanted, moved),
                        authoritative,
                        context,
                        subject: None,
                    },
                    ground,
                );
            }
        });
        self.entity_section_moved_id(uid);
        Ok(after.subtract(from).components())
    }

    /// Client arm of [`EntityRef::set_delta_movement`]: replaces the client copy's velocity
    /// without sending a packet.
    pub fn entity_set_delta_movement(
        &mut self,
        entity: EntityRef,
        velocity: [f64; 3],
    ) -> Result<(), MoveWriteError> {
        if !velocity.iter().all(|v| v.is_finite()) {
            return Err(MoveWriteError::NotFinite);
        }
        let (is_local, id) = self.client_move_write_context(entity)?;
        let uid = entity.id();
        let v = Vec3::new(velocity[0], velocity[1], velocity[2]);
        if is_local {
            let player = self
                .common
                .player
                .as_mut()
                .ok_or(MoveWriteError::Unavailable)?;
            player.velocity = v;
            return Ok(());
        }
        if let Some(handle) = self.client_walk_entity(uid) {
            with_entity_mut!(self.common, handle, e => *e.velocity_mut() = v);
            return Ok(());
        }
        if let Some(pending) = self
            .client
            .remote
            .as_mut()
            .and_then(|r| r.pending_items.get_mut(&id))
        {
            pending.velocity = v;
            return Ok(());
        }
        if let Some(h) = self.common.hook.as_mut().filter(|h| h.id() == uid) {
            h.velocity = v;
            return Ok(());
        }
        if let Some(h) = self.client.remote_hooks.iter_mut().find(|h| h.id == uid) {
            h.velocity = v;
            return Ok(());
        }
        if crate::game::client_side::potions::remote_thrown_motion(&mut self.common.potions, uid, v)
        {
            return Ok(());
        }
        if self.client_entity_exists(id, uid) {
            Err(MoveWriteError::Unavailable)
        } else {
            Err(MoveWriteError::Stale)
        }
    }

    /// Client arm of [`EntityRef::push`]: adds `delta` to the client copy's velocity without
    /// sending a packet.
    pub fn entity_push(
        &mut self,
        entity: EntityRef,
        delta: [f64; 3],
    ) -> Result<(), MoveWriteError> {
        if !delta.iter().all(|v| v.is_finite()) {
            return Err(MoveWriteError::NotFinite);
        }
        let (is_local, id) = self.client_move_write_context(entity)?;
        let uid = entity.id();
        let add = Vec3::new(delta[0], delta[1], delta[2]);
        if is_local {
            let player = self
                .common
                .player
                .as_mut()
                .ok_or(MoveWriteError::Unavailable)?;
            let next = player.velocity.add_vector(add);
            if !next.is_finite() {
                return Err(MoveWriteError::NotFinite);
            }
            player.velocity = next;
            return Ok(());
        }
        if let Some(handle) = self.client_walk_entity(uid) {
            let next = with_entity!(self.common, handle, e => e.velocity().add_vector(add));
            if !next.is_finite() {
                return Err(MoveWriteError::NotFinite);
            }
            with_entity_mut!(self.common, handle, e => *e.velocity_mut() = next);
            return Ok(());
        }
        if let Some(pending) = self
            .client
            .remote
            .as_mut()
            .and_then(|r| r.pending_items.get_mut(&id))
        {
            let next = pending.velocity.add_vector(add);
            if !next.is_finite() {
                return Err(MoveWriteError::NotFinite);
            }
            pending.velocity = next;
            return Ok(());
        }
        if let Some(h) = self.common.hook.as_mut().filter(|h| h.id() == uid) {
            let next = h.velocity.add_vector(add);
            if !next.is_finite() {
                return Err(MoveWriteError::NotFinite);
            }
            h.velocity = next;
            return Ok(());
        }
        if let Some(h) = self.client.remote_hooks.iter_mut().find(|h| h.id == uid) {
            let next = h.velocity.add_vector(add);
            if !next.is_finite() {
                return Err(MoveWriteError::NotFinite);
            }
            h.velocity = next;
            return Ok(());
        }
        if self.client_entity_exists(id, uid) {
            Err(MoveWriteError::Unavailable)
        } else {
            Err(MoveWriteError::Stale)
        }
    }

    /// Client arm of [`EntityRef::set_on_ground`]: updates the client copy's ground flag and
    /// retained supporting block without moving it or sending a packet.
    pub fn entity_set_on_ground(
        &mut self,
        entity: EntityRef,
        on_ground: bool,
    ) -> Result<(), MoveWriteError> {
        let (is_local, id) = self.client_move_write_context(entity)?;
        let uid = entity.id();
        if is_local {
            let Some(body) = self.common.player.as_ref() else {
                return Err(MoveWriteError::Unavailable);
            };
            let position = body.position;
            let bounds = body.bounds();
            let descending = body.shift_key_down;
            let held = self
                .common
                .inventory
                .get(self.common.selected)
                .and_then(Option::as_ref)
                .map(|s| s.item.as_ref());
            let mut subject = body.powder_snow_subject();
            subject.leather_boots =
                sunrise_gameplay_common::worn_boots::leather_boots(&self.common.armor);
            let mut scene = SceneCollisions {
                world: &self.common.world,
                binding: self.common.collision,
                subject: Some(subject),
            };
            let mut ground = body.ground;
            ground.on_ground = on_ground;
            let scan = scene.update_ground_support(
                &mut ground,
                position,
                bounds,
                None,
                player_context(uid, position.y, descending, held),
            );
            let Some(body) = self.common.player.as_mut() else {
                return Err(MoveWriteError::Unavailable);
            };
            body.ground = ground;
            return scan.map_err(|_| MoveWriteError::Unavailable);
        }
        if let Some(handle) = self.client_walk_entity(uid) {
            return with_entity_mut!(self.common, handle, e => {
                let entity_type_tags = &self
                    .common
                    .server_items
                    .as_deref()
                    .unwrap_or_else(|| self.common.res.items())
                    .entity_type_tags;
                match e.update_retained_ground(
                    &self.common.world,
                    self.common.collision,
                    entity_type_tags,
                    on_ground,
                    None,
                ) {
                    Ok(true) => Ok(()),
                    Ok(false) | Err(_) => Err(MoveWriteError::Unavailable),
                }
            });
        }
        if let Some(h) = self.common.hook.as_mut().filter(|h| h.id() == uid) {
            let (at, bounds, mut ground) = (h.position, h.bounds(), h.ground);
            ground.on_ground = on_ground;
            let mut scene = SceneCollisions {
                world: &self.common.world,
                binding: self.common.collision,
                subject: None,
            };
            let scan = scene.update_ground_support(
                &mut ground,
                at,
                bounds,
                None,
                BodyMotion::entity_context(uid, at),
            );
            h.ground = ground;
            return scan.map_err(|_| MoveWriteError::Unavailable);
        }
        if self.client_entity_exists(id, uid) {
            Err(MoveWriteError::Unavailable)
        } else {
            Err(MoveWriteError::Stale)
        }
    }

    /// Client arm of [`EntityRef::reset_fall_distance`]: clears the client copy's accumulated
    /// fall distance without sending a packet.
    pub fn entity_reset_fall_distance(&mut self, entity: EntityRef) -> Result<(), MoveWriteError> {
        let (is_local, id) = self.client_move_write_context(entity)?;
        let uid = entity.id();
        if is_local {
            let player = self
                .common
                .player
                .as_mut()
                .ok_or(MoveWriteError::Unavailable)?;
            player.fall_distance = 0.0;
            return Ok(());
        }
        if let Some(handle) = self.client_walk_entity(uid) {
            with_entity_mut!(self.common, handle, e => e.reset_fall_distance());
            return Ok(());
        }
        if self.client_entity_exists(id, uid) {
            Ok(())
        } else {
            Err(MoveWriteError::Stale)
        }
    }

    pub(in crate::game) fn client_entity_delta_movement(
        &self,
        entity: EntityRef,
    ) -> Option<[f64; 3]> {
        let t = self.native_client_entity_target(entity)?;
        let v = match t {
            Target::Player => self.common.player.as_ref()?.velocity,
            _ => match self.client_walk_entity(entity.id()) {
                Some(h) => with_entity!(self, h, e => e.velocity()),
                None => Vec3::ZERO,
            },
        };
        Some([v.x, v.y, v.z])
    }

    pub(in crate::game) fn client_entity_bounding_box(
        &self,
        entity: EntityRef,
    ) -> Option<[[f64; 3]; 2]> {
        if let Some(pos) = self.side_client_display_position(entity) {
            return Some([pos; 2]);
        }
        if let Ok((remote, id)) = self.native_client_entity_context(entity)
            && let Some(row) = remote.general.rows.get(&id)
        {
            return Some(corners(row.bounds()));
        }
        let t = self.native_client_entity_target(entity)?;
        if t == Target::Player && self.client.remote.is_some() {
            return Some(corners(self.common.player.as_ref()?.bounds()));
        }
        if let Some(h) = self.client_walk_entity(entity.id()) {
            return Some(corners(with_entity!(self, h, e => {
                self.client_copy_box(e.id(), e.position(), e.bounds())
            })));
        }
        let (lo, hi) = match t {
            Target::Other(id) => {
                let i = self.client.interactions.get(&(id as i32))?;
                return Some(corners(i.bounds()));
            }
            Target::DragonPart(id) => {
                let dragon = self.common.entities.dragon.as_ref()?;
                let part =
                    sunrise_gameplay_common::game::dragon_common::dragon_part_index(dragon.id, id)?;
                return DragonPartRef::new(id, dragon, part)
                    .projected_bounds()
                    .map(corners);
            }
            Target::Crystal(id) => {
                let c = self.common.entities.crystals.iter().find(|c| c.id == id)?;
                return Some(corners(self.client_copy_box(
                    id,
                    c.projected_position(),
                    c.projected_bounds()?,
                )));
            }
            Target::Cushion(_) | Target::Frame(_) | Target::Painting(_) => {
                with_common_entity_projection(&self.common, t, |entity| {
                    entity.projected_raw_bounds()
                })
                .flatten()?
            }
            _ => return None,
        };
        if lo.iter().chain(&hi).any(|v| !v.is_finite()) {
            return None;
        }
        Some([lo, hi])
    }

    pub(in crate::game) fn client_entity_eye_height(&self, entity: EntityRef) -> Option<f64> {
        if let Some(target) = self.native_client_entity_target(entity) {
            return Some(self.target_eye_height(target));
        }
        let (remote, id) = self.native_client_entity_context(entity).ok()?;
        remote.tracked(id)?;
        self.client
            .interactions
            .get(&id)
            .map(|i| f64::from(i.eye_height()))
    }
}

use sunrise_gameplay_common::game::dragon_common::DragonCommonGameExt1 as _;
use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
use sunrise_gameplay_common::game::side_ops::player::PlayerSideGameExt as _;

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use sunrise_protocol::entity_data::{PaintingHolder, PaintingVariant, Value};
    use sunrise_sim::entities::Painting;

    #[test]
    #[ignore = "daily"]
    fn negative_width_inline_painting_keeps_raw_corners() {
        use crate::game::client_side::native_client_session::tests::logged_client;
        use crate::game::client_side::native_entity_refs::tests::with_client_game;
        use crate::game::client_side::remote_client::Tracked;

        with_client_game(|game| {
            let _server = logged_client(game);
            let id = 901;
            game.common.entities.paintings.push(Painting {
                attachment_lifetime: Default::default(),
                join: Default::default(),
                id,
                pos: [10, 65, -3],
                facing: 2,
                variant: Some(Arc::from("minecraft:kebab")),
                asset: None,
                width: 1,
                height: 1,
                check_interval: 0,
                ticks: 0,
            });
            game.remote_object_data(
                id as i32,
                &[(
                    9,
                    0,
                    Value::PaintingVariant(PaintingHolder::Direct(PaintingVariant {
                        width: -2,
                        height: 1,
                        asset_id: "minecraft:kebab".to_owned(),
                        title: None,
                        author: None,
                    })),
                )],
            );
            game.client.remote.as_mut().unwrap().entities.insert(
                id as i32,
                Tracked {
                    previous_yaw: 180.0,
                    ..Tracked::new(
                        "minecraft:painting".to_owned(),
                        [10.5, 65.5, -2.5],
                        180.0,
                        0.0,
                    )
                },
            );
            let (lo, hi) = game
                .common
                .entities
                .paintings
                .iter()
                .find(|p| p.id == id)
                .unwrap()
                .bounds();
            assert!(lo[0] > hi[0]);
            let epoch = game.common.native_lifecycle.epoch().unwrap();
            assert_eq!(
                game.client_entity_bounding_box(EntityRef::new(epoch, id)),
                Some([lo, hi])
            );
        });
    }
}
