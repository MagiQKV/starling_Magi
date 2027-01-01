use mod_api::{EntityId, EntityReadError, EntityRef, MoveCause, MoveWriteError};
use sunrise_core::geometry::Vec3;
use sunrise_gameplay_common::game::CollisionContext;
use sunrise_gameplay_common::game::commands_common::Target;
use sunrise_gameplay_common::game::entity::{DragonPartRef, Entity as _, EntityProjection as _};
use sunrise_gameplay_common::game::entity_sections::EntitySectionsGameExt1 as _;
use sunrise_gameplay_common::game::fishing_common::bounds;
use sunrise_gameplay_common::game::general::general_type_catalog;
use sunrise_gameplay_common::game::native_entity_motion_values::corners;
use sunrise_gameplay_common::game::native_entity_refs_common::body_family;
use sunrise_gameplay_common::game::piston_push::{
    MoveWho, PistonPushGameExt1 as _, pushed_movement,
};
use sunrise_gameplay_common::game::player_identity::PlayerIdentityGameExt1 as _;
use sunrise_level::collisions::{PowderSnowSubject, SceneCollisions};
use sunrise_sim::mobs::Mob;
use sunrise_sim::motion::{BodyCollision, BodyMotion, player_context};
use sunrise_sim::store::family::Family;
use sunrise_sim::store::key::EntityKey;
use sunrise_sim::store::move_gate::MoveGate;
use sunrise_sim::store::occupant::ClientOccupant;
use sunrise_world::entity_move::MoverType;

/// Runs `record` on `e`'s retained ground and keeps the result where the kind owns it.
fn record_owned_ground<E: sunrise_gameplay_common::game::entity::Entity>(
    e: &mut E,
    base: &mut sunrise_sim::store::base::EntityBase,
    record: impl FnOnce(&mut sunrise_world::ground_support::GroundState) -> bool,
) -> Option<bool> {
    let mut ground = e.ground_state(base)?;
    let on_ground = record(&mut ground);
    e.set_ground_state(base, ground);
    Some(on_ground)
}

impl crate::game::ClientGame<'_> {
    pub(in crate::game::client_side) fn client_walk_entity(&self, id: u32) -> Option<EntityKey> {
        self.client.replicas.key_by_wire(EntityId::new(id)?)
    }

    fn client_family(
        &self,
        bodies: &sunrise_gameplay_common::game::resident_state::LevelBodies,
        key: EntityKey,
    ) -> Option<Family> {
        let kind = self.client.replica_store.base(key)?.kind;
        body_family(bodies, key, kind)
    }

    /// The local player's hook, found by its entity id.
    fn client_own_hook(&self, lp: &crate::game::ClientTurn, uid: u32) -> Option<EntityKey> {
        let (key, _) = self.common.own_hook(&lp.common, self.own_uuid(lp))?;
        (self.client.replica_store.base(key)?.id.get() == uid).then_some(key)
    }

    /// The support collision of a pushed mob or armour stand, from its replica base.
    fn client_living_collision<'a>(
        &'a self,
        lp: &'a crate::game::ClientTurn,
        key: EntityKey,
    ) -> Option<(CollisionContext<'a>, PowderSnowSubject<'a>)> {
        let base = self.client.replica_store.base(key)?;
        let tags = &self
            .common
            .server_items
            .as_deref()
            .unwrap_or_else(|| self.common.res.items())
            .entity_type_tags;
        if let Some(mob) = lp.common.lv.bodies.mobs.get(key) {
            return Some(Mob::support_collision(mob, base, Some(tags)));
        }
        let stand = lp.common.lv.bodies.armor_stands.get(key)?;
        Some(stand.support_collision(base.id.get(), base.position(), base.fall_distance))
    }

    /// Mirrors a replica position write into the interaction copy and its pick section.
    fn client_mirror_moved_position(&mut self, uid: u32, to: Vec3) {
        if let Some(inter) = self.client.interactions.get_mut(&(uid as i32)) {
            inter.position = to;
        }
        self.pick_section_move(uid, to.components());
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

    fn client_entity_exists(&self, lp: &crate::game::ClientTurn, id: i32, uid: u32) -> bool {
        self.client_walk_entity(uid).is_some()
            || (self.client.remote.is_some() && self.client.tracked_entity(id).is_some())
            || self.resident_dragon_part(lp, uid).is_some()
            || self.client_own_hook(lp, uid).is_some()
            || self
                .client
                .replicas
                .key_by_wire_i32(uid as i32)
                .is_some_and(|k| lp.common.lv.bodies.hooks.contains(k))
            || self.client.interactions.contains_key(&id)
    }

    /// Client arm of [`EntityRef::set_pos`]: places the local player or any tracked client
    /// entity at `pos` in place without sending a packet.
    pub fn entity_set_pos(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        entity: EntityRef,
        pos: [f64; 3],
    ) -> Result<(), MoveWriteError> {
        if !pos.iter().all(|v| v.is_finite()) {
            return Err(MoveWriteError::NotFinite);
        }
        let (is_local, id) = self.client_move_write_context(entity)?;
        let uid = entity.id().get();
        let v = Vec3::new(pos[0], pos[1], pos[2]);
        if is_local {
            let player = lp
                .common
                .pl
                .player
                .as_mut()
                .ok_or(MoveWriteError::Unavailable)?;
            let from = player.position;
            player.position = v;
            self.remote_entity_section_step(lp, uid, from, v);
            return Ok(());
        }
        let key = self.client_walk_entity(uid);
        if self.resident_dragon_part(lp, uid).is_some()
            || key.is_some_and(|k| {
                lp.common.lv.bodies.item_frames.contains(k)
                    || lp.common.lv.bodies.paintings.contains(k)
            })
        {
            return Err(MoveWriteError::Unavailable);
        }
        let mut updated = false;
        if let Some(key) = key {
            self.client
                .replica_store
                .edit()
                .set_position(ClientOccupant(key), v);
            if let Some(mob) = lp
                .common
                .lv
                .bodies
                .mobs
                .get_mut(key)
                .filter(|m| m.species() == sunrise_sim::mobs::Species::Shulker)
            {
                let mut base = self
                    .client
                    .replica_store
                    .base(key)
                    .copied()
                    .ok_or(MoveWriteError::Stale)?;
                let slid = sunrise_sim::mobs::shulker::client_set_pos(
                    mob, &mut base, pos[0], pos[1], pos[2],
                );
                self.client
                    .replica_store
                    .edit()
                    .set_position(ClientOccupant(key), base.position());
                if slid && let Some(pose) = self.client.replicas.live_pose_mut(key) {
                    pose.old_pos = base.position();
                }
            }
            if let Some(c) = lp.common.lv.bodies.cushions.get_mut(key) {
                c.pos = [v.x.floor() as i32, v.y.floor() as i32, v.z.floor() as i32];
            }
            if let Some(d) = lp.common.lv.bodies.dragons.get_mut(key) {
                d.position = v;
                self.common.place_dragon_parts(&mut lp.common);
            }
            let at = self
                .client
                .replica_store
                .base(key)
                .map_or(v, |base| base.position());
            self.client_mirror_moved_position(uid, at);
            updated = true;
        } else if let Some(inter) = self.client.interactions.get_mut(&id) {
            inter.position = v;
            updated = true;
        } else if self.side_has_remote_text_display(id) {
            self.move_display(id, Some(pos), None);
            updated = true;
        }
        if !updated {
            return Err(MoveWriteError::Stale);
        }
        self.entity_section_moved_id(lp, uid);
        Ok(())
    }

    /// Client arm of [`EntityRef::move_by`]: enforces vanilla's `Entity.canSimulateMovement`
    /// check only when `cause == MoveCause::SelfMovement`, and runs collided movement without
    /// sending a packet.
    pub fn entity_move_by(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        entity: EntityRef,
        delta: [f64; 3],
        cause: MoveCause,
    ) -> Result<[f64; 3], MoveWriteError> {
        if !delta.iter().all(|v| v.is_finite()) {
            return Err(MoveWriteError::NotFinite);
        }
        let mover = sunrise_sim::move_gate::mover_of(cause).ok_or(MoveWriteError::Unavailable)?;
        let (is_local, id) = self.client_move_write_context(entity)?;
        let uid = entity.id().get();
        let [x, y, z] = delta;
        if is_local {
            if lp.common.pl.player.is_none() {
                return Err(MoveWriteError::Unavailable);
            }
            return self
                .client_in_this_levels_colliders(lp, |game, lp| {
                    game.move_local_player(lp, mover, Vec3::new(x, y, z), false)
                })
                .map_err(|_| MoveWriteError::Unavailable)?
                .map(Vec3::components)
                .ok_or(MoveWriteError::Unavailable);
        }
        if !self.client_entity_exists(lp, id, uid) {
            return Err(MoveWriteError::Stale);
        }
        if cause == MoveCause::SelfMovement && !self.client_can_simulate_movement(lp, uid) {
            return Err(MoveWriteError::NotSimulatedHere);
        }
        let key = self
            .client_walk_entity(uid)
            .ok_or(MoveWriteError::Unavailable)?;
        self.client_in_this_levels_colliders(lp, |game, lp| {
            game.client_move_listed_entity(lp, key, uid, mover, Vec3::new(x, y, z))
        })
    }

    fn client_move_listed_entity(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        key: EntityKey,
        uid: u32,
        mover: MoverType,
        delta: Vec3,
    ) -> Result<[f64; 3], MoveWriteError> {
        let target = MoveWho::Entity(key);
        let from = self
            .client
            .replica_store
            .base(key)
            .ok_or(MoveWriteError::Stale)?
            .position();
        let body = self
            .common
            .listed_body(
                self.client.replica_store.view(),
                &lp.common.lv.bodies,
                key,
                None,
            )
            .ok_or(MoveWriteError::Unavailable)?;
        if self
            .common
            .pushed_no_physics(self.client.replica_store.view(), target)
        {
            let new_pos = from.add_vector(delta);
            self.client
                .replica_store
                .edit()
                .set_position(ClientOccupant(key), new_pos);
            if let Some(d) = lp.common.lv.bodies.dragons.get_mut(key) {
                d.position = new_pos;
                self.common.place_dragon_parts(&mut lp.common);
            }
            self.client_mirror_moved_position(uid, new_pos);
            self.entity_section_moved_id(lp, uid);
            let after = self
                .client
                .replica_store
                .base(key)
                .ok_or(MoveWriteError::Stale)?
                .position();
            return Ok(after.subtract(from).components());
        }
        let wanted = if mover == MoverType::Piston {
            self.common
                .limit_listed_piston(&mut lp.common, key, delta)
                .unwrap_or(Vec3::ZERO)
        } else {
            delta
        };
        if wanted == Vec3::ZERO {
            return Ok([0.0; 3]);
        }
        let kind = self
            .client
            .replica_store
            .base(key)
            .ok_or(MoveWriteError::Stale)?
            .kind;
        let entities = self.pushed_entity_colliders(lp, kind, body.bounds);
        let living = self.client_living_collision(lp, key);
        let mut gate = MoveGate::arm(mover, wanted);
        let moved = pushed_movement(
            &mut gate,
            uid,
            SceneCollisions {
                world: &lp.common.lv.world,
                binding: self.common.collision,
                subject: living.as_ref().map(|(_, s)| *s),
            },
            lp.common.lv.border.geometry(),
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
            let new_pos = from.add_vector(moved);
            self.client
                .replica_store
                .edit()
                .set_position(ClientOccupant(key), new_pos);
            if let Some(d) = lp.common.lv.bodies.dragons.get_mut(key) {
                d.position = new_pos;
                self.common.place_dragon_parts(&mut lp.common);
            }
            self.client_mirror_moved_position(uid, new_pos);
        }
        let mut base = *self
            .client
            .replica_store
            .base(key)
            .ok_or(MoveWriteError::Stale)?;
        let (after, entity_id) = (base.position(), base.id.get());
        let bounds = self
            .client
            .replica_store
            .bounds(key)
            .ok_or(MoveWriteError::Stale)?;
        let authoritative = self.client_can_simulate_movement(lp, uid);
        let family = self.client_family(&lp.common.lv.bodies, key);
        let motion = BodyMotion {
            world: &lp.common.lv.world,
            collision: self.common.collision,
            facts: self.common.res.facts(),
            blocks: Some(&self.common.res.motion().blocks),
            context: &self.common.loop_context,
            side: None,
        };
        let context = BodyMotion::entity_context(entity_id, after);
        let record = |ground: &mut sunrise_world::ground_support::GroundState| {
            motion.record_move(
                BodyCollision {
                    footprint: (after, bounds),
                    movement: (wanted, moved),
                    authoritative,
                    context,
                    subject: None,
                },
                ground,
            );
            ground.on_ground
        };
        let on_ground = match family {
            Some(Family::Mob) => lp.common.lv.bodies.mobs.get_mut(key).map(|mob| {
                let mut ground = mob.ground.with_flags(base.flags);
                let on_ground = record(&mut ground);
                mob.ground = sunrise_sim::mobs::MobGround::store(ground, &mut base.flags);
                on_ground
            }),
            Some(Family::Item) => lp
                .common
                .lv
                .bodies
                .items
                .get_mut(key)
                .and_then(|e| record_owned_ground(e, &mut base, record)),
            Some(Family::Orb) => lp
                .common
                .lv
                .bodies
                .orbs
                .get_mut(key)
                .and_then(|e| record_owned_ground(e, &mut base, record)),
            Some(Family::Projectile) => lp
                .common
                .lv
                .bodies
                .projectiles
                .get_mut(key)
                .and_then(|e| record_owned_ground(e, &mut base, record)),
            Some(Family::Tnt) => lp
                .common
                .lv
                .bodies
                .tnts
                .get_mut(key)
                .and_then(|e| record_owned_ground(e, &mut base, record)),
            Some(Family::Falling) => lp
                .common
                .lv
                .bodies
                .falling
                .get_mut(key)
                .and_then(|e| record_owned_ground(e, &mut base, record)),
            Some(Family::Boat) => lp
                .common
                .lv
                .bodies
                .boats
                .get_mut(key)
                .and_then(|e| record_owned_ground(e, &mut base, record)),
            Some(Family::Cart) => lp
                .common
                .lv
                .bodies
                .carts
                .get_mut(key)
                .and_then(|e| record_owned_ground(e, &mut base, record)),
            Some(Family::ArmorStand) => lp
                .common
                .lv
                .bodies
                .armor_stands
                .get_mut(key)
                .and_then(|e| record_owned_ground(e, &mut base, record)),
            _ => None,
        };
        if let Some(on_ground) = on_ground {
            let mut edit = self.client.replica_store.edit();
            if let Some((mut live, _)) = edit.turn_view(key) {
                live.set_on_ground(on_ground);
            }
        }
        self.entity_section_moved_id(lp, uid);
        Ok(after.subtract(from).components())
    }

    /// Client arm of [`EntityRef::set_delta_movement`]: replaces the client copy's velocity
    /// without sending a packet.
    pub fn entity_set_delta_movement(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        entity: EntityRef,
        velocity: [f64; 3],
    ) -> Result<(), MoveWriteError> {
        if !velocity.iter().all(|v| v.is_finite()) {
            return Err(MoveWriteError::NotFinite);
        }
        let (is_local, id) = self.client_move_write_context(entity)?;
        let uid = entity.id().get();
        let v = Vec3::new(velocity[0], velocity[1], velocity[2]);
        if is_local {
            let player = lp
                .common
                .pl
                .player
                .as_mut()
                .ok_or(MoveWriteError::Unavailable)?;
            player.velocity = v;
            return Ok(());
        }
        if let Some(key) = self.client_walk_entity(uid) {
            let mut edit = self.client.replica_store.edit();
            let (mut live, _) = edit.turn_view(key).ok_or(MoveWriteError::Stale)?;
            live.set_velocity(v);
            return Ok(());
        }
        if self.client_entity_exists(lp, id, uid) {
            Err(MoveWriteError::Unavailable)
        } else {
            Err(MoveWriteError::Stale)
        }
    }

    /// Client arm of [`EntityRef::push`]: adds `delta` to the client copy's velocity without
    /// sending a packet.
    pub fn entity_push(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        entity: EntityRef,
        delta: [f64; 3],
    ) -> Result<(), MoveWriteError> {
        if !delta.iter().all(|v| v.is_finite()) {
            return Err(MoveWriteError::NotFinite);
        }
        let (is_local, id) = self.client_move_write_context(entity)?;
        let uid = entity.id().get();
        let add = Vec3::new(delta[0], delta[1], delta[2]);
        if is_local {
            let player = lp
                .common
                .pl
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
        if let Some(key) = self.client_walk_entity(uid) {
            let current = self
                .client
                .replica_store
                .base(key)
                .ok_or(MoveWriteError::Stale)?
                .velocity;
            let next = current.add_vector(add);
            if !next.is_finite() {
                return Err(MoveWriteError::NotFinite);
            }
            let mut edit = self.client.replica_store.edit();
            let (mut live, _) = edit.turn_view(key).ok_or(MoveWriteError::Stale)?;
            live.set_velocity(next);
            return Ok(());
        }
        if self.client_entity_exists(lp, id, uid) {
            Err(MoveWriteError::Unavailable)
        } else {
            Err(MoveWriteError::Stale)
        }
    }

    /// Client arm of [`EntityRef::set_on_ground`]: updates the client copy's ground flag and
    /// retained supporting block without moving it or sending a packet.
    pub fn entity_set_on_ground(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        entity: EntityRef,
        on_ground: bool,
    ) -> Result<(), MoveWriteError> {
        let (is_local, id) = self.client_move_write_context(entity)?;
        let uid = entity.id().get();
        if is_local {
            let Some(body) = lp.common.pl.player.as_ref() else {
                return Err(MoveWriteError::Unavailable);
            };
            let position = body.position;
            let bounds = body.bounds();
            let descending = body.shift_key_down;
            let held = lp
                .common
                .pl
                .inventory
                .get(lp.common.pl.selected)
                .and_then(Option::as_ref)
                .map(|s| s.item.as_ref());
            let mut subject = body.powder_snow_subject();
            subject.leather_boots =
                sunrise_gameplay_common::worn_boots::leather_boots(&lp.common.pl.armor);
            let mut scene = SceneCollisions {
                world: &lp.common.lv.world,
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
            let Some(body) = lp.common.pl.player.as_mut() else {
                return Err(MoveWriteError::Unavailable);
            };
            body.ground = ground;
            return scan.map_err(|_| MoveWriteError::Unavailable);
        }
        if let Some(key) = self.client_own_hook(lp, uid) {
            let at = self
                .client
                .replica_store
                .base(key)
                .ok_or(MoveWriteError::Stale)?
                .position();
            let mut ground = lp
                .common
                .lv
                .bodies
                .hooks
                .get(key)
                .ok_or(MoveWriteError::Stale)?
                .ground;
            ground.on_ground = on_ground;
            let mut scene = SceneCollisions {
                world: &lp.common.lv.world,
                binding: self.common.collision,
                subject: None,
            };
            let scan = scene.update_ground_support(
                &mut ground,
                at,
                bounds(at),
                None,
                BodyMotion::entity_context(uid, at),
            );
            if let Some(hook) = lp.common.lv.bodies.hooks.get_mut(key) {
                hook.ground = ground;
            }
            return scan.map_err(|_| MoveWriteError::Unavailable);
        }
        if let Some(key) = self.client_walk_entity(uid) {
            let Some(family) = self.client_family(&lp.common.lv.bodies, key) else {
                return Err(MoveWriteError::Unavailable);
            };
            let entity_type_tags = &self
                .common
                .server_items
                .as_deref()
                .unwrap_or_else(|| self.common.res.items())
                .entity_type_tags;
            let world = &lp.common.lv.world;
            let binding = self.common.collision;
            let mut base = *self
                .client
                .replica_store
                .base(key)
                .ok_or(MoveWriteError::Stale)?;
            let retained = match family {
                Family::Mob => lp
                    .common
                    .lv
                    .bodies
                    .mobs
                    .get_mut(key)
                    .zip(sunrise_sim::mobs::mob_synced_ref(
                        &self.client.replica_store,
                        key,
                    ))
                    .map(|(mob, synced)| {
                        sunrise_sim::mobs::MobEntityMut { mob, synced }.update_retained_ground(
                            &mut base,
                            world,
                            binding,
                            entity_type_tags,
                            on_ground,
                            None,
                        )
                    }),
                Family::Item => lp.common.lv.bodies.items.get_mut(key).map(|e| {
                    e.update_retained_ground(
                        &mut base,
                        world,
                        binding,
                        entity_type_tags,
                        on_ground,
                        None,
                    )
                }),
                Family::Orb => lp.common.lv.bodies.orbs.get_mut(key).map(|e| {
                    e.update_retained_ground(
                        &mut base,
                        world,
                        binding,
                        entity_type_tags,
                        on_ground,
                        None,
                    )
                }),
                Family::Projectile => lp.common.lv.bodies.projectiles.get_mut(key).map(|e| {
                    e.update_retained_ground(
                        &mut base,
                        world,
                        binding,
                        entity_type_tags,
                        on_ground,
                        None,
                    )
                }),
                Family::Tnt => lp.common.lv.bodies.tnts.get_mut(key).map(|e| {
                    e.update_retained_ground(
                        &mut base,
                        world,
                        binding,
                        entity_type_tags,
                        on_ground,
                        None,
                    )
                }),
                Family::Falling => lp.common.lv.bodies.falling.get_mut(key).map(|e| {
                    e.update_retained_ground(
                        &mut base,
                        world,
                        binding,
                        entity_type_tags,
                        on_ground,
                        None,
                    )
                }),
                Family::Boat => lp.common.lv.bodies.boats.get_mut(key).map(|e| {
                    e.update_retained_ground(
                        &mut base,
                        world,
                        binding,
                        entity_type_tags,
                        on_ground,
                        None,
                    )
                }),
                Family::Cart => lp.common.lv.bodies.carts.get_mut(key).map(|e| {
                    e.update_retained_ground(
                        &mut base,
                        world,
                        binding,
                        entity_type_tags,
                        on_ground,
                        None,
                    )
                }),
                Family::ArmorStand => lp.common.lv.bodies.armor_stands.get_mut(key).map(|e| {
                    e.update_retained_ground(
                        &mut base,
                        world,
                        binding,
                        entity_type_tags,
                        on_ground,
                        None,
                    )
                }),
                _ => None,
            };
            let persists = match retained {
                Some(Ok(true)) => true,
                Some(Err(_)) => matches!(family, Family::Mob),
                _ => false,
            };
            if persists {
                let mut edit = self.client.replica_store.edit();
                if let Some((mut live, _)) = edit.turn_view(key) {
                    live.set_on_ground(on_ground);
                }
            }
            if !matches!(retained, Some(Ok(true))) {
                return Err(MoveWriteError::Unavailable);
            }
            return Ok(());
        }
        if self.client_entity_exists(lp, id, uid) {
            Err(MoveWriteError::Unavailable)
        } else {
            Err(MoveWriteError::Stale)
        }
    }

    /// Client arm of [`EntityRef::reset_fall_distance`]: clears the client copy's accumulated
    /// fall distance without sending a packet.
    pub fn entity_reset_fall_distance(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        entity: EntityRef,
    ) -> Result<(), MoveWriteError> {
        let (is_local, id) = self.client_move_write_context(entity)?;
        let uid = entity.id().get();
        if is_local {
            let player = lp
                .common
                .pl
                .player
                .as_mut()
                .ok_or(MoveWriteError::Unavailable)?;
            player.fall_distance = 0.0;
            return Ok(());
        }
        if let Some(key) = self.client_walk_entity(uid) {
            let mut edit = self.client.replica_store.edit();
            let (mut live, _) = edit.turn_view(key).ok_or(MoveWriteError::Stale)?;
            live.set_fall_distance(0.0);
            return Ok(());
        }
        if self.client_entity_exists(lp, id, uid) {
            Ok(())
        } else {
            Err(MoveWriteError::Stale)
        }
    }

    pub(in crate::game) fn client_entity_delta_movement(
        &self,
        lp: &crate::game::ClientTurn,
        entity: EntityRef,
    ) -> Option<[f64; 3]> {
        let t = self.native_client_entity_target(lp, entity)?;
        let v = match t {
            Target::Player => lp.common.pl.player.as_ref()?.velocity,
            _ => match self.client_walk_entity(entity.id().get()) {
                Some(key) => self
                    .client
                    .replica_store
                    .base(key)
                    .map_or(Vec3::ZERO, |base| base.velocity),
                None => Vec3::ZERO,
            },
        };
        Some([v.x, v.y, v.z])
    }

    pub(in crate::game) fn client_entity_bounding_box(
        &self,
        lp: &crate::game::ClientTurn,
        entity: EntityRef,
    ) -> Option<[[f64; 3]; 2]> {
        if let Some(pos) = self.side_client_display_position(entity) {
            return Some([pos; 2]);
        }
        let uid = entity.id().get();
        if let Some(key) = self.client_walk_entity(uid)
            && let Some(row) = self
                .client
                .remote
                .as_ref()
                .and_then(|r| r.general.rows.get(&(uid as i32)))
            && let Some(base) = self.client.replica_store.base(key)
        {
            return Some(corners(
                general_type_catalog().bounds(row.type_slot, base.position()),
            ));
        }
        let t = self.native_client_entity_target(lp, entity)?;
        if t == Target::Player && self.client.remote.is_some() {
            return Some(corners(lp.common.pl.player.as_ref()?.bounds()));
        }
        if let Some(key) = self.client_walk_entity(uid)
            && !matches!(
                t,
                Target::Crystal(_)
                    | Target::DragonPart(_)
                    | Target::Cushion(_)
                    | Target::Frame(_)
                    | Target::Painting(_)
                    | Target::Other(_)
            )
        {
            let base = self.client.replica_store.base(key)?;
            let bounds = self.client.replica_store.bounds(key)?;
            return Some(corners(self.client_copy_box(
                lp,
                uid,
                base.position(),
                bounds,
            )));
        }
        let (lo, hi) = match t {
            Target::Other(id) => {
                let i = self.client.interactions.get(&(id as i32))?;
                return Some(corners(i.bounds()));
            }
            Target::DragonPart(id) => {
                let (dragon_key, dragon) = lp.common.lv.bodies.dragons.iter().next()?;
                let dragon_id = self.client.replicas.wire_of_key(dragon_key)?.get();
                let part =
                    sunrise_gameplay_common::game::dragon_common::dragon_part_index(dragon_id, id)?;
                return DragonPartRef::new(id, dragon, part)
                    .projected_bounds()
                    .map(corners);
            }
            Target::Crystal(id) => {
                let key = self.client.replicas.key_by_wire(EntityId::new(id)?)?;
                if !lp.common.lv.bodies.crystals.contains(key) {
                    return None;
                }
                let p = self.client.replica_store.view().base(key)?.position();
                let vanilla = sunrise_core::geometry::Aabb::new(
                    Vec3::new(p.x - 1.0, p.y, p.z - 1.0),
                    Vec3::new(p.x + 1.0, p.y + 2.0, p.z + 1.0),
                );
                let bounds = sunrise_sim::pose::SizeAnswer::sized_box(
                    self.client
                        .replicas
                        .live_pose(key)
                        .and_then(|p| p.size_answer),
                    sunrise_gameplay_common::game::dragon_common::Crystal::DIMENSIONS,
                    p,
                    vanilla,
                );
                return Some(corners(self.client_copy_box(lp, id, p, bounds)));
            }
            Target::Cushion(_) | Target::Frame(_) | Target::Painting(_) => {
                let key = self.client_walk_entity(uid)?;
                let bodies = &lp.common.lv.bodies;
                match t {
                    Target::Painting(_) => bodies.paintings.get(key)?.bounds(),
                    Target::Frame(_) => bodies.item_frames.get(key)?.bounds(),
                    _ => bodies
                        .cushions
                        .get(key)?
                        .bounds_at(self.client.replica_store.base(key)?.position()),
                }
            }
            _ => return None,
        };
        if lo.iter().chain(&hi).any(|v| !v.is_finite()) {
            return None;
        }
        Some([lo, hi])
    }

    pub(in crate::game) fn client_entity_eye_height(
        &self,
        lp: &crate::game::ClientTurn,
        entity: EntityRef,
    ) -> Option<f64> {
        if let Some(target) = self.native_client_entity_target(lp, entity) {
            return Some(self.target_eye_height(lp, target));
        }
        let (_, id) = self.native_client_entity_context(entity).ok()?;
        self.client.tracked(id)?;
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
    use sunrise_level::chunk::Chunk;
    use sunrise_protocol::entity_data::{PaintingHolder, PaintingVariant, Value};
    use sunrise_protocol::packets::play::{self, Clientbound as C};
    use sunrise_sim::entities::Painting;

    #[test]
    #[ignore = "daily"]
    fn negative_width_inline_painting_keeps_raw_corners() {
        use crate::game::client_side::native_client_session::tests::logged_client;
        use crate::game::client_side::native_entity_refs::tests::with_client_game;

        with_client_game(|game| {
            game.with_here(|game, lp| {
                let _server = logged_client(game, lp);
                game.client
                    .streaming
                    .insert_remote(&mut lp.common.lv.world, Chunk::empty(0, 0));
                let id: i32 = 901;
                let kind = game
                    .client
                    .remote
                    .as_ref()
                    .unwrap()
                    .builtin
                    .get("minecraft:entity_type")
                    .unwrap()
                    .id("minecraft:painting")
                    .unwrap();
                game.handle_packet(
                    lp,
                    C::AddEntity(play::AddEntity {
                        id,
                        uuid: 0x4984_0000 + id as u128,
                        kind,
                        position: [10.5, 65.5, -2.5],
                        velocity: [0.0; 3],
                        pitch: 0,
                        yaw: 0,
                        head_yaw: 0,
                        data: 0,
                    }),
                )
                .unwrap();
                let key = game
                    .client
                    .replicas
                    .key_by_wire(EntityId::new(id as u32).unwrap())
                    .unwrap();
                lp.common.lv.bodies.paintings.insert(
                    key,
                    Painting {
                        attachment_lifetime: Default::default(),
                        pos: [10, 65, -3],
                        facing: 2,
                        variant: Some(Arc::from("minecraft:kebab")),
                        asset: None,
                        width: 1,
                        height: 1,
                        check_interval: 0,
                        ticks: 0,
                    },
                );
                game.remote_object_data(
                    lp,
                    id,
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
                let (lo, hi) = lp.common.lv.bodies.paintings.get(key).unwrap().bounds();
                assert!(lo[0] > hi[0]);
                let entity = game.client_entity_ref(key).unwrap();
                assert_eq!(game.client_entity_bounding_box(lp, entity), Some([lo, hi]));
            })
        });
    }

    #[test]
    #[ignore = "daily"]
    fn remote_players_mod_mobs_and_mod_thrown_projectiles_resolve_a_pushable_family() {
        use crate::game::client_side::native_entity_refs::tests::with_client_game;
        use crate::game::client_side::remote_mob_data::tests::fixture_mob;
        use mod_api::__private::{entity_types as vt, parts_installation::entity_type_key};
        use sunrise_core::geometry::Aabb;
        use sunrise_sim::projectiles::{Projectile, ProjectileKind};
        use sunrise_sim::store::base::{DEFAULT_MAX_AIR, EntityBase};
        use sunrise_sim::store::classes_generated::KIND_COUNT;
        use sunrise_sim::store::cold::ColdBase;
        use sunrise_sim::store::entity_store::FamilyBody;

        const AT: Vec3 = Vec3::new(0.5, 64.0, 0.5);

        fn admit(
            game: &mut crate::game::ClientGame<'_>,
            id: u32,
            kind: mod_api::EntityTypeKey,
            body: FamilyBody,
        ) -> EntityKey {
            let base = EntityBase::new(
                EntityId::new(id).expect("nonzero"),
                kind,
                [0, 0, 0, id as i32],
                AT,
                DEFAULT_MAX_AIR,
            );
            let bounds = Aabb::new(AT, AT.add_vector(Vec3::new(0.6, 1.8, 0.6)));
            let mut edit = game.client.replica_store.edit();
            let key = edit
                .spawn_with_body(base, ColdBase::new(), bounds, body, true)
                .expect("a fresh store has no clash");
            edit.commit();
            key
        }

        with_client_game(|game| {
            game.with_here(|game, lp| {
                let modded = entity_type_key(KIND_COUNT as u32);
                let player = admit(game, 901, vt::PLAYER, FamilyBody::for_kind(vt::PLAYER));
                let mob = admit(
                    game,
                    902,
                    modded,
                    FamilyBody::for_entity(modded, true, false),
                );
                let thrown = admit(
                    game,
                    903,
                    modded,
                    FamilyBody::for_entity(modded, false, true),
                );
                let bodies = &mut lp.common.lv.bodies;
                bodies.mobs.insert(player, fixture_mob("minecraft:zombie"));
                bodies.mobs.insert(mob, fixture_mob("minecraft:zombie"));
                bodies
                    .projectiles
                    .insert(thrown, Projectile::new(ProjectileKind::Snowball, AT, None));
                for (key, uid, family) in [
                    (player, 901, Family::Mob),
                    (mob, 902, Family::Mob),
                    (thrown, 903, Family::Projectile),
                ] {
                    assert_eq!(game.client_family(&lp.common.lv.bodies, key), Some(family));
                    let moved = game
                        .client_move_listed_entity(lp, key, uid, MoverType::Piston, Vec3::ZERO)
                        .expect("a body the piston pushes");
                    assert_eq!(moved, [0.0; 3]);
                }
            })
        });
    }
}
