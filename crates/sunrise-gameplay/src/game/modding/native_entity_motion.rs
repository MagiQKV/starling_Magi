//! An entity's motion and shape for native server mods, through an
//! `EntityRef` (docs/modding/src/how-to/native-mods.md, "Entity and level handles", #7387):
//! velocity, ground, box, eyes and view. They read the entity a handle names
//! as `native_entity_refs.rs` finds it, and return `None` (or `false`) for a
//! stale handle. On a client (API @API:client_entity_refs@) they read the
//! entities the server shows the window, and nothing moves one.
use super::commands::{Target, entity_key_of};
use super::native_mob_refs::mob_body;
use mod_api::{ClipBlock, ClipFluid, ClipHit, CollisionContext, EntityRef, MoveWriteError};
use std::ops::ControlFlow;
use sunrise_core::geometry::Vec3;
use sunrise_core::position::BlockPos;
use sunrise_gameplay_common::game::entity::Entity as _;
use sunrise_gameplay_common::game::native_entity_motion_values::{
    corners, on_block_position, turned_view_vector,
};
use sunrise_gameplay_common::game::native_entity_refs_common::ClipRay;
use sunrise_gameplay_common::game::native_entity_refs_common::store_family;
use sunrise_gameplay_common::game::resident_state::walks;
use sunrise_level::collisions::SceneCollisions;
use sunrise_sim::motion::player_context;
use sunrise_sim::store::{
    entity_store::LiveActorMut, family::Family, key::EntityKey, occupant::ServerOccupant,
};

/// The end of a ray `distance` blocks from `from` along the unit vector `look`
/// (`from.add(look.scale(distance))`).
pub(in crate::game::server_side) fn ray_end(
    from: [f64; 3],
    look: [f64; 3],
    distance: f64,
) -> [f64; 3] {
    std::array::from_fn(|i| from[i] + look[i] * distance)
}

impl crate::game::ServerGame<'_> {
    /// The key and family of the entity `entity` names, when the shared entity walk covers it.
    fn walked(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        entity: EntityRef,
    ) -> Option<(EntityKey, Family)> {
        let key = self.server_entity_key(lp, entity)?;
        let family = store_family(lp.common.lv.store.base(key)?.kind)?;
        walks(family).then_some((key, family))
    }
    /// Runs `f` on the live actor of `key` inside one journaled server edit, committed after.
    pub(in crate::game) fn edit_actor<R>(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        f: impl FnOnce(&mut LiveActorMut<'_, ServerOccupant>) -> R,
    ) -> Option<R> {
        self.ensure_host_store_scope(lp);
        let pin = self
            .server
            .levels
            .0
            .pin_lifetime(lp.common.lv.store.lifetime())
            .ok()?;
        let mut edit = lp
            .common
            .lv
            .store
            .edit_server(self.server.levels.0.directory_mut(), pin);
        let out = edit.turn_view(key).map(|(mut actor, _)| f(&mut actor));
        edit.commit();
        out
    }
    /// The entity's velocity in blocks a tick (`Entity.getDeltaMovement`). A
    /// player's is the move its client last reported (`getKnownMovement`); an
    /// entity Sunrise doesn't simulate (a display, a painting) has none, so
    /// zero. On a client, another entity's is the motion the server last
    /// sent it (`Entity.lerpMotion`). API 379.
    pub(in crate::game) fn server_entity_delta_movement(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        entity: EntityRef,
    ) -> Option<[f64; 3]> {
        let t = self.native_entity_target(lp, entity)?;
        if let Some(g) = self
            .native_target_conn(lp, t)
            .and_then(|conn| self.command_guest_read(lp, conn))
        {
            let (at, before) = (g.position(), g.body.presence.previous_position);
            return Some(std::array::from_fn(|i| at[i] - before[i]));
        }
        let v = self
            .walked(lp, entity)
            .and_then(|(key, _)| lp.common.lv.store.base(key))
            .map_or(Vec3::ZERO, |base| base.velocity);
        Some([v.x, v.y, v.z])
    }
    /// `Entity.getKnownSpeed`, in blocks a tick: a player's reported move; a
    /// vehicle with a live controlling player, that player's; else what the
    /// entity moved in its last tick (`computeSpeed`: position minus the
    /// previous tick's). Every list the walk keeps has a previous position.
    /// A frame, painting, crystal, spawner, cloud, fangs or marker never
    /// moves, so zero; the dragon uses its own previous position.
    pub fn native_entity_known_speed(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        entity: EntityRef,
    ) -> Option<Vec3> {
        let t = self.native_entity_target(lp, entity)?;
        if let Some(g) = self
            .native_target_conn(lp, t)
            .and_then(|conn| self.command_guest_read(lp, conn))
        {
            return Some(g.body.known_movement);
        }
        if matches!(t, Target::Player) {
            return Some(self.known_player_movement(lp));
        }
        if let Some(rider) = self.native_controlling_player(lp, t, entity) {
            return self.native_entity_known_speed(lp, rider);
        }
        if let Target::Dragon(_) = t {
            let key = self.server_entity_key(lp, entity)?;
            let d = lp.common.lv.bodies.dragons.get(key)?;
            return Some(
                lp.common
                    .lv
                    .store
                    .base(key)?
                    .position()
                    .subtract(d.previous),
            );
        }
        Some(
            self.walked(lp, entity)
                .and_then(|(key, family)| {
                    let previous = match family {
                        Family::Mob => lp.common.lv.bodies.mobs.get(key)?.server_old().pos,
                        _ => sunrise_gameplay_common::level_body!(
                            walked, get, &lp.common.lv.bodies, family, key, mob = none,
                            e => e.previous_position()
                        )?,
                    };
                    Some(lp.common.lv.store.base(key)?.position().subtract(previous))
                })
                .unwrap_or(Vec3::ZERO),
        )
    }
    /// Whether `Entity.getControllingPassenger` can be a player: a boat's
    /// first passenger, or a mount's rider as `equine::controlled` decides
    /// (saddled; a pig or strider's rider holding the stick; a harnessed
    /// happy ghast), the rule the mount code steers by.
    pub fn native_steered(&self, lp: &crate::game::server_side::ServerTurn, t: Target) -> bool {
        match t {
            Target::Boat(_) => true,
            Target::Mob(id) => self.level_occupant(lp, id).is_some_and(|occupant| {
                self.with_ride_facts(lp, |facts, graph| {
                    facts
                        .controlling_occupant(graph, occupant)
                        .is_some_and(|c| c.player().is_some())
                })
            }),
            _ => false,
        }
    }
    /// `Entity.getControllingPassenger` when it is a player.
    pub(in crate::game::server_side) fn native_controlling_player(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        t: Target,
        entity: EntityRef,
    ) -> Option<EntityRef> {
        let steered = self.native_steered(lp, t);
        let mut first = None;
        let _ = self
            .entity_visit_passengers(lp, entity, &mut |rider| {
                first = Some(rider);
                ControlFlow::Break(())
            })
            .ok()?;
        let first = first?;
        let player = matches!(
            self.native_entity_target(lp, first)?,
            Target::Player | Target::Guest(_)
        );
        (steered && player).then_some(first)
    }
    /// Replaces `Entity.deltaMovement` without sending a packet or setting `needsSync`.
    pub fn entity_set_delta_movement(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        entity: EntityRef,
        velocity: [f64; 3],
    ) -> Result<(), MoveWriteError> {
        if !velocity.iter().all(|v| v.is_finite()) {
            return Err(MoveWriteError::NotFinite);
        }
        let target = self.server_entity_target_for_move_write(lp, entity)?;
        let [x, y, z] = velocity;
        let velocity = Vec3::new(x, y, z);
        if matches!(target, Target::Player | Target::Guest(_)) {
            let (_, motion) = self
                .player_motion_mut(lp, target)
                .ok_or(MoveWriteError::Unavailable)?;
            motion.velocity = velocity;
            return Ok(());
        }
        let (key, _) = self.walked(lp, entity).ok_or(MoveWriteError::Unavailable)?;
        self.edit_actor(lp, key, |actor| actor.set_velocity(velocity))
            .ok_or(MoveWriteError::Unavailable)
    }
    /// `Entity.fallDistance` on the server body, including the player's accepted moves.
    pub(in crate::game) fn entity_fall_distance(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        entity: EntityRef,
    ) -> Option<f64> {
        match self.native_entity_target(lp, entity)? {
            Target::Player => Some(lp.common.pl.player.as_ref()?.fall_distance),
            Target::Guest(conn) => Some(
                self.command_guest_read(lp, conn)?
                    .body
                    .body
                    .motion()?
                    .fall_distance,
            ),
            _ => Some(
                self.walked(lp, entity)
                    .and_then(|(key, _)| lp.common.lv.store.base(key))
                    .map_or(0.0, |base| base.fall_distance),
            ),
        }
    }
    /// `Entity.resetFallDistance`: how far the entity has fallen is forgotten, so its next
    /// landing hurts it as a step does (a fan's or a launcher's push, a mod's soft block).
    /// Players too, the acting one and guests.
    pub fn entity_reset_fall_distance(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        entity: EntityRef,
    ) -> Result<(), MoveWriteError> {
        let target = self.server_entity_target_for_move_write(lp, entity)?;
        if matches!(target, Target::Player | Target::Guest(_)) {
            let (_, motion) = self
                .player_motion_mut(lp, target)
                .ok_or(MoveWriteError::Unavailable)?;
            motion.fall_distance = 0.0;
            return Ok(());
        }
        if let Some(key) = self.server_entity_key(lp, entity) {
            let family = lp
                .common
                .lv
                .store
                .base(key)
                .and_then(|base| store_family(base.kind));
            self.edit_actor(lp, key, |actor| actor.set_fall_distance(0.0));
            let bodies = &mut lp.common.lv.bodies;
            match family {
                Some(Family::Boat) => {
                    if let Some(b) = bodies.boats.get_mut(key) {
                        b.fall_distance = 0.0;
                    }
                }
                Some(Family::Cart) => {
                    if let Some(c) = bodies.carts.get_mut(key) {
                        c.fall_distance = 0.0;
                    }
                }
                Some(Family::Tnt) => {
                    if let Some(t) = bodies.tnts.get_mut(key) {
                        t.fall_distance = 0.0;
                    }
                }
                Some(Family::Falling) => {
                    if let Some(f) = bodies.falling.get_mut(key) {
                        f.fall_distance = 0.0;
                    }
                }
                Some(Family::Projectile) => {
                    if let Some(p) = bodies.projectiles.get_mut(key) {
                        p.fall_distance = 0.0;
                        if let Some(arrow) = p.arrow.as_deref_mut() {
                            arrow.fall_distance = 0.0;
                        }
                    }
                }
                Some(Family::Rocket) => {
                    if let Some(r) = bodies.rockets.get_mut(key) {
                        r.fall_distance = 0.0;
                    }
                }
                Some(Family::Trident) => {
                    if let Some(t) = bodies.tridents.get_mut(key) {
                        t.fall_distance = 0.0;
                    }
                }
                Some(Family::General) => {
                    if let Some(g) = bodies.general.get_mut(key) {
                        g.fall_distance = 0.0;
                    }
                }
                Some(Family::Hook) => {
                    if let Some(h) = bodies.hooks.get_mut(key) {
                        h.fall_distance = 0.0;
                    }
                }
                Some(Family::Crystal) => {
                    if let Some(c) = bodies.crystals.get_mut(key) {
                        c.fall.1 = 0.0;
                    }
                }
                Some(Family::Cloud) => {
                    if let Some(c) = bodies.clouds.get_mut(key) {
                        c.fall_distance = 0.0;
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }
    /// `Entity.horizontalCollision` of a general row's last move.
    pub(in crate::game) fn entity_horizontal_collision(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        entity: EntityRef,
    ) -> Option<bool> {
        let Target::General(id) = self.native_entity_target(lp, entity)? else {
            return None;
        };
        let key = entity_key_of(&lp.common.lv.store, id)?;
        Some(lp.common.lv.bodies.general.get(key)?.horizontal_collision)
    }
    /// `Entity.verticalCollision` of a general row's last move.
    pub(in crate::game) fn entity_vertical_collision(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        entity: EntityRef,
    ) -> Option<bool> {
        let Target::General(id) = self.native_entity_target(lp, entity)? else {
            return None;
        };
        let key = entity_key_of(&lp.common.lv.store, id)?;
        Some(lp.common.lv.bodies.general.get(key)?.vertical_collision)
    }
    /// `Entity.setOnGround` on its live server body, with no movement or fall processing.
    pub fn entity_set_on_ground(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        entity: EntityRef,
        on_ground: bool,
    ) -> Result<(), MoveWriteError> {
        let target = self.server_entity_target_for_move_write(lp, entity)?;
        match target {
            Target::Player | Target::Guest(_) => {
                self.set_server_player_ground(lp, target, entity.id().get(), on_ground)
            }
            Target::Hook(id) => self.set_fishing_hook_ground(lp, id, on_ground),
            // A general row keeps the flag itself, with no support block to refresh.
            Target::General(id) => {
                let key = entity_key_of(&lp.common.lv.store, id).ok_or(MoveWriteError::Stale)?;
                lp.common
                    .lv
                    .bodies
                    .general
                    .get_mut(key)
                    .ok_or(MoveWriteError::Stale)?
                    .on_ground = on_ground;
                self.edit_actor(lp, key, |actor| actor.set_on_ground(on_ground));
                Ok(())
            }
            _ => {
                let (key, family) = self.walked(lp, entity).ok_or(MoveWriteError::Unavailable)?;
                let lv = &mut lp.common.lv;
                let mut base = *lv.store.base(key).ok_or(MoveWriteError::Unavailable)?;
                let scan = match family {
                    Family::Mob => {
                        let synced = sunrise_sim::mobs::mob_synced_ref(&lv.store, key)
                            .ok_or(MoveWriteError::Unavailable)?;
                        let mob = lv
                            .bodies
                            .mobs
                            .get_mut(key)
                            .ok_or(MoveWriteError::Unavailable)?;
                        Some(
                            sunrise_sim::mobs::turn::MobEntityMut { mob, synced }
                                .update_retained_ground(
                                    &mut base,
                                    &lv.world,
                                    self.common.collision,
                                    &server_world_items!(self).entity_type_tags,
                                    on_ground,
                                    None,
                                ),
                        )
                    }
                    _ => sunrise_gameplay_common::level_body!(
                        walked, get_mut, &mut lv.bodies, family, key, mob = none,
                        e => e.update_retained_ground(
                            &mut base,
                            &lv.world,
                            self.common.collision,
                            &server_world_items!(self).entity_type_tags,
                            on_ground,
                            None,
                        )
                    ),
                }
                .ok_or(MoveWriteError::Unavailable)?;
                // The flag is written before the support scan, so a failed scan keeps it.
                if !matches!(scan, Ok(false)) {
                    self.edit_actor(lp, key, |actor| actor.set_on_ground(on_ground));
                }
                match scan {
                    Ok(true) => Ok(()),
                    Ok(false) | Err(_) => Err(MoveWriteError::Unavailable),
                }
            }
        }
    }

    /// The acting player's record and motion must agree when the guest turn ends. A parked
    /// player's position and equipment belong to its hub row, not to the last simulated motion.
    pub(in crate::game::server_side) fn set_server_player_ground(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        target: Target,
        entity_id: u32,
        on_ground: bool,
    ) -> Result<(), MoveWriteError> {
        let Some(body) = self.native_player_body(lp, target) else {
            return Err(MoveWriteError::Unavailable);
        };
        let (world, position, bounds, descending, held, armor) = match target {
            Target::Player => (
                &lp.common.lv.world,
                body.position,
                body.bounds(),
                // PlayerInput updates the presence before the sneak callback and the body tick.
                self.server
                    .players
                    .actor_conn()
                    .map_or(body.shift_key_down, |_| lp.pl.presence.sneaking),
                lp.common
                    .pl
                    .inventory
                    .get(lp.common.pl.selected)
                    .and_then(Option::as_ref),
                &lp.common.pl.armor,
            ),
            Target::Guest(conn) => {
                let Some(guest) = self.command_guest(conn) else {
                    return Err(MoveWriteError::Stale);
                };
                let world = if guest.dimension == lp.common.lv.dim().id() {
                    &lp.common.lv.world
                } else {
                    self.server
                        .levels
                        .0
                        .home_of(&guest.dimension)
                        .map(|l| &l.common.world)
                        .ok_or(MoveWriteError::Unavailable)?
                };
                let record = self
                    .server
                    .players
                    .get(guest.player)
                    .expect("a parked guest's record is at rest");
                let (view, parts, mode) = (record.view(), record.body_view(), record.mode_view());
                let [x, y, z] = parts.body.position();
                (
                    world,
                    Vec3::new(x, y, z),
                    guest.bounds(parts, mode),
                    parts.presence.sneaking,
                    view.main_hand(),
                    view.items.armor,
                )
            }
            _ => return Err(MoveWriteError::Unavailable),
        };
        let mut subject = body.powder_snow_subject();
        subject.leather_boots = super::worn_boots::leather_boots(armor);
        let mut scene = SceneCollisions {
            world,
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
            player_context(
                entity_id,
                position.y,
                descending,
                held.map(|s| s.item.as_ref()),
            ),
        );
        let Some(body) = self.native_player_body_mut(lp, target) else {
            return Err(MoveWriteError::Unavailable);
        };
        body.ground = ground;
        if matches!(target, Target::Player) {
            lp.pl.out.ground_written = Some(on_ground);
        }
        scan.map_err(|_| MoveWriteError::Unavailable)
    }

    /// The entity's box (`Entity.getBoundingBox`): its lowest and highest
    /// corner. Displays and markers have zero-sized physical boxes. A client display's
    /// corners coincide at its committed tick position, not its rendering box or packet target.
    /// Interactions use their saved dimensions. End crystals have their 2 x 2 box.
    /// None for the dragon; a dragon part's is its own. API 379.
    pub(in crate::game) fn server_entity_bounding_box(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        entity: EntityRef,
    ) -> Option<[[f64; 3]; 2]> {
        let t = self.native_entity_target(lp, entity)?;
        if let Some(g) = self
            .native_target_conn(lp, t)
            .and_then(|conn| self.command_guest_read(lp, conn))
        {
            return Some(corners(g.bounds()));
        }
        if let Some((key, _)) = self.walked(lp, entity) {
            return Some(corners(lp.common.lv.store.bounds(key)?));
        }
        let (lo, hi) = match t {
            Target::Other(_) | Target::DragonPart(_) | Target::Crystal(_) => {
                return crate::game::server_side::commands_server::targets::with_server_entity_projection(lp,
                    self,
                    t,
                    |entity| entity.projected_bounds(),
                )
                .flatten()
                .map(corners);
            }
            Target::Cushion(_) | Target::Frame(_) | Target::Painting(_) => {
                crate::game::server_side::commands_server::targets::with_server_entity_projection(
                    lp,
                    self,
                    t,
                    |entity| entity.projected_raw_bounds(),
                )
                .flatten()?
            }
            _ => return None,
        };
        if lo.iter().chain(&hi).any(|v| !v.is_finite()) {
            return None;
        }
        Some([lo, hi])
    }

    pub(in crate::game) fn server_entity_eye_height(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        entity: EntityRef,
    ) -> Option<f64> {
        let target = self.native_entity_target(lp, entity)?;
        Some(self.server_target_eye_height(lp, target))
    }
    /// The unit vector the entity looks along (`Entity.getViewVector`, from
    /// its pitch and yaw). API 379.
    pub fn entity_view_vector(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        entity: EntityRef,
    ) -> Option<[f64; 3]> {
        let [yaw, pitch] = self.entity_rotation(lp, entity)?;
        Some(turned_view_vector(yaw, pitch, 0.0))
    }
    /// `Entity.mainSupportingBlockPos`, retained by bodies with a shared ground state.
    /// Families that have not moved onto that state still use their existing support read.
    pub(in crate::game::server_side) fn native_supporting_block(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        entity: EntityRef,
        t: Target,
    ) -> Option<BlockPos> {
        match t {
            Target::Player => return lp.common.pl.player.as_ref()?.ground.supporting_block,
            Target::Guest(conn) => {
                return self
                    .command_guest_read(lp, conn)?
                    .body
                    .body
                    .motion()?
                    .ground
                    .supporting_block;
            }
            Target::Hook(id) => return self.fishing_hook_by_id(lp, id)?.1.ground.supporting_block,
            _ => {}
        }
        let (key, family) = self.walked(lp, entity)?;
        let base = *lp.common.lv.store.base(key)?;
        let ground = match family {
            Family::Mob => Some(
                lp.common
                    .lv
                    .bodies
                    .mobs
                    .get(key)?
                    .ground
                    .with_flags(base.flags),
            ),
            _ => sunrise_gameplay_common::level_body!(
                walked, get, &lp.common.lv.bodies, family, key, mob = none,
                e => e.ground_state(&base)
            )?,
        };
        if let Some(ground) = ground {
            return ground.supporting_block;
        }
        if !self.entity_on_ground(lp, entity)? {
            return None;
        }
        let position = lp.common.lv.store.base(key)?.position();
        let bounds = lp.common.lv.store.bounds(key)?;
        self.supporting_block(lp, position, bounds)
    }
    /// The block the entity stands on (`Entity.getOnPos`). API 379.
    pub fn entity_on_block(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        entity: EntityRef,
    ) -> Option<[i32; 3]> {
        let t = self.native_entity_target(lp, entity)?;
        let [x, y, z] = self.entity_position(lp, entity)?;
        Some(on_block_position(
            self.native_supporting_block(lp, entity, t),
            Vec3::new(x, y, z),
        ))
    }

    fn entity_pick_view_vector(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        entity: EntityRef,
    ) -> Option<[f64; 3]> {
        let target = self.native_entity_read_target(lp, entity)?;
        let [mut yaw, pitch] = self.target_rotation(lp, target);
        // LivingEntity.getViewYRot(1.0F) is head yaw, not body yaw.
        match target {
            Target::Mob(id) => {
                yaw = mob_body(lp, id)?.head_yaw;
            }
            Target::Player | Target::Guest(_) => {
                if let Some(guest) = self
                    .native_target_conn(lp, target)
                    .and_then(|conn| self.command_guest_read(lp, conn))
                {
                    yaw = guest.body.presence.head_yaw;
                }
            }
            _ => {}
        }
        Some(turned_view_vector(yaw, pitch, 0.0))
    }
    /// What the entity looks at within `distance` blocks of its eyes (`Entity.pick`):
    /// block outlines with `ClipFluid::Any` when `include_fluids` is true else `None`.
    pub(in crate::game) fn entity_pick(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        entity: EntityRef,
        distance: f64,
        include_fluids: bool,
    ) -> Option<ClipHit> {
        if !distance.is_finite() {
            return None;
        }
        let from = self.entity_eye_position(lp, entity)?;
        let to = ray_end(from, self.entity_pick_view_vector(lp, entity)?, distance);
        let fluids = if include_fluids {
            ClipFluid::Any
        } else {
            ClipFluid::None
        };
        match self.level_clip_ray(
            lp,
            self.entity_level(lp, entity)?,
            from,
            to,
            ClipBlock::Outline,
            fluids,
            CollisionContext::Empty,
        ) {
            Ok(ClipRay::Reached(hit)) => Some(hit),
            Ok(ClipRay::Unloaded(_)) | Err(_) => None,
        }
    }
    /// The square of the distance from the entity's feet to `pos`
    /// (`Entity.distanceToSqr`). API 379.
    pub(in crate::game) fn entity_distance_to_sqr(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        entity: EntityRef,
        pos: [f64; 3],
    ) -> Option<f64> {
        let p = self.entity_position(lp, entity)?;
        let [dx, dy, dz] = std::array::from_fn(|i| p[i] - pos[i]);
        Some(dx * dx + dy * dy + dz * dz)
    }
}

use sunrise_gameplay_common::game::commands_common::CommandsCommonGameExt2 as _;

use sunrise_gameplay_common::game::held_items::HeldItemsGameExt1 as _;

use sunrise_gameplay_common::game::native_entity_motion_values::NativeEntityMotionValuesGameExt1 as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt5 as _;

#[cfg(test)]
pub(in crate::game) mod tests {
    use sunrise_gameplay_common::game::SideGame as _;
    use sunrise_gameplay_common::game::native_entity_motion_values::NativeEntityMotionValuesGameExt1 as _;
    use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
    use sunrise_gameplay_common::game::server_side::native_entity_motion::tests::assert_near;

    use super::ServerOccupant;
    use mod_api::EntityRef;
    use sunrise_core::geometry::{Aabb, Vec3};
    use sunrise_gameplay_common::game::entity::Entity as _;
    use sunrise_gameplay_common::game::resident_state::LevelBodies;
    use sunrise_sim::store::{
        base::{DEFAULT_MAX_AIR, EntityBase},
        cold::ColdBase,
        entity_store::FamilyBody,
        key::EntityKey,
    };

    fn admit_parts(id: u32, kind: &str, at: Vec3, yaw: f32) -> (EntityBase, ColdBase) {
        let kind = mod_api::__private::resolved_entity_type_key(kind).unwrap();
        let mut base = EntityBase::new(
            mod_api::EntityId::new(id).unwrap(),
            kind,
            [0, 0, 0, id as i32],
            at,
            DEFAULT_MAX_AIR,
        );
        base.yaw = yaw;
        (base, ColdBase::new())
    }

    fn admit_body(
        game: &mut crate::game::ServerGame<'_>,
        lp: &mut crate::game::server_side::ServerTurn,
        base: EntityBase,
        insert: impl FnOnce(&mut LevelBodies, EntityKey),
    ) -> EntityKey {
        let at = base.position();
        let bounds = Aabb::new(at, Vec3::new(at.x + 1.0, at.y + 1.0, at.z + 1.0));
        let body = FamilyBody::for_kind(base.kind);
        crate::game::server_side::entity_io::admit_loaded_body(
            game,
            lp,
            base,
            ColdBase::new(),
            bounds,
            body,
            &[],
            true,
            insert,
        )
        .unwrap()
    }

    fn stale_ref(entity: EntityRef, id: u32) -> EntityRef {
        EntityRef::new(
            mod_api::WorldEpoch::new(entity.epoch().get() + 1),
            mod_api::EntityId::new(id).unwrap(),
            mod_api::Incarnation::ENTITY,
        )
    }

    fn move_to(
        game: &mut crate::game::ServerGame<'_>,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        to: Vec3,
    ) {
        game.ensure_host_store_scope(lp);
        let pin = game
            .server
            .levels
            .0
            .pin_lifetime(lp.common.lv.store.lifetime())
            .unwrap();
        let mut edit = lp
            .common
            .lv
            .store
            .edit_server(game.server.levels.0.directory_mut(), pin);
        edit.set_position(ServerOccupant::Entity(key), to);
        edit.commit();
    }

    fn mob_ground(
        game: &mut crate::game::ServerGame<'_>,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        on_ground: bool,
    ) {
        let lv = &mut lp.common.lv;
        let mut base = *lv.store.base(key).unwrap();
        let synced = sunrise_sim::mobs::mob_synced_ref(&lv.store, key).unwrap();
        let mob = lv.bodies.mobs.get_mut(key).unwrap();
        let _ = sunrise_sim::mobs::turn::MobEntityMut { mob, synced }.update_retained_ground(
            &mut base,
            &lv.world,
            game.common.collision,
            &world_items!(game).entity_type_tags,
            on_ground,
            None,
        );
        game.edit_actor(lp, key, |actor| actor.set_on_ground(on_ground));
    }

    /// Unit vectors worked out by hand from `Entity.calculateViewVector`
    /// (`x = -sin(yaw) cos(pitch)`, `y = -sin(pitch)`, `z = cos(yaw) cos(pitch)`),
    /// the look turned 90 degrees up for the up vector.
    #[test]
    fn the_up_vector_tilts_with_the_look() {
        let half = std::f64::consts::FRAC_1_SQRT_2;
        // Level and facing south: straight up.
        assert_near(super::turned_view_vector(0.0, 0.0, -90.0), [0.0, 1.0, 0.0]);
        // Looking down 45 degrees, the top of the head leans forward (south).
        assert_near(
            super::turned_view_vector(0.0, 45.0, -90.0),
            [0.0, half, half],
        );
        // The same look facing west (yaw 90): forward is -x.
        assert_near(
            super::turned_view_vector(90.0, 45.0, -90.0),
            [-half, half, 0.0],
        );
        // Looking straight up, the head's top points back (north when facing south).
        assert_near(
            super::turned_view_vector(0.0, -90.0, -90.0),
            [0.0, 0.0, -1.0],
        );
        // No turn is the view vector itself: south, and down 30 degrees.
        assert_near(super::turned_view_vector(0.0, 0.0, 0.0), [0.0, 0.0, 1.0]);
        assert_near(
            super::turned_view_vector(0.0, 30.0, 0.0),
            [0.0, -0.5, 3.0_f64.sqrt() / 2.0],
        );
    }

    #[test]
    fn on_block_is_the_support_else_the_cell_just_under_the_feet() {
        use sunrise_core::position::BlockPos;
        let feet = Vec3::new(0.9, 65.0, -0.2);
        // A support wins even where it is not under the feet's own column.
        assert_eq!(
            super::on_block_position(Some(BlockPos::new(1, 64, -1)), feet),
            [1, 64, -1]
        );
        // None: the cell under the feet; a hair under, so the block of a flush stand.
        assert_eq!(super::on_block_position(None, feet), [0, 64, -1]);
        assert_eq!(
            super::on_block_position(None, Vec3::new(0.5, 65.5, 0.5)),
            [0, 65, 0]
        );
    }

    #[test]
    fn a_pick_ray_ends_a_distance_along_the_look() {
        assert_eq!(
            super::ray_end([1.0, 2.0, 3.0], [0.0, -1.0, 0.0], 4.5),
            [1.0, -2.5, 3.0]
        );
        assert_eq!(
            super::ray_end([1.0, 2.0, 3.0], [0.6, 0.0, 0.8], 0.0),
            [1.0, 2.0, 3.0]
        );
        assert_eq!(
            super::ray_end([1.0, 2.0, 3.0], [0.0, 0.0, 1.0], -2.5),
            [1.0, 2.0, 0.5]
        );
    }

    #[test]
    #[ignore = "daily"]
    fn on_block_picks_the_support_nearest_the_entity_and_pick_clips_blocks() {
        use crate::game::native_entity_refs::tests::with_game;
        use mod_api::BlockFace;
        use std::sync::Arc;
        use sunrise_level::chunk::Chunk;
        use sunrise_sim::mobs::Mob;
        with_game(|game| {
            game.with_turn(|game, lp| {
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                let stone = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:stone")
                    .unwrap();
                let kind = game
                    .res
                    .mob_types()
                    .get("minecraft:zombie")
                    .unwrap()
                    .clone();
                // A zombie 0.6 wide straddling x = 1: its box is over blocks 0 and 1.
                let (base, cold) =
                    admit_parts(40, "minecraft:zombie", Vec3::new(0.9, 65.0, 0.5), 0.0);
                let key = game.admit_new_mob(lp, base, cold, Mob::new(kind, 0.0));
                let entity = game.entity(lp, 40).unwrap();
                // Only block 1 is under the box: it supports, not the block of the feet's own column.
                lp.common.lv.world.set(1, 64, 0, stone).unwrap();
                mob_ground(game, lp, key, true);
                assert_eq!(game.entity_on_block(lp, entity), Some([1, 64, 0]));
                // Adding a nearer block doesn't change the support until the next check.
                lp.common.lv.world.set(0, 64, 0, stone).unwrap();
                assert_eq!(game.entity_on_block(lp, entity), Some([1, 64, 0]));
                mob_ground(game, lp, key, true);
                assert_eq!(game.entity_on_block(lp, entity), Some([0, 64, 0]));
                move_to(game, lp, key, Vec3::new(1.1, 65.0, 0.5));
                mob_ground(game, lp, key, true);
                assert_eq!(game.entity_on_block(lp, entity), Some([1, 64, 0]));
                // Off the ground there is no support: the cell under the feet.
                move_to(game, lp, key, Vec3::new(0.9, 65.0, 0.5));
                mob_ground(game, lp, key, false);
                assert_eq!(game.entity_on_block(lp, entity), Some([0, 64, 0]));
                let air = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:air")
                    .unwrap();
                lp.common.lv.world.set(0, 64, 0, air).unwrap();
                mob_ground(game, lp, key, true);
                assert_eq!(game.entity_on_block(lp, entity), Some([1, 64, 0]));

                // Facing south (yaw 0) level, the eyes see a block two cells ahead.
                move_to(game, lp, key, Vec3::new(0.5, 65.0, 0.5));
                let eyes = game.entity_eye_position(lp, entity).unwrap();
                let wall = [0, eyes[1].floor() as i32, 2];
                lp.common
                    .lv
                    .world
                    .set(wall[0], wall[1], wall[2], stone)
                    .unwrap();
                let hit = game.entity_pick(lp, entity, 3.0, false).unwrap();
                assert!(!hit.miss);
                assert_eq!(hit.block, wall);
                assert_eq!(hit.face, BlockFace::North);
                assert_near(hit.location, [0.5, eyes[1], 2.0]);
                // Too short a ray misses, as does one over an empty column.
                assert!(game.entity_pick(lp, entity, 1.0, false).unwrap().miss);
                move_to(game, lp, key, Vec3::new(5.5, 65.0, 0.5));
                assert!(game.entity_pick(lp, entity, 3.0, false).unwrap().miss);
                // A ray into a column that is not loaded has no answer, neither a miss nor a hit.
                move_to(game, lp, key, Vec3::new(5.5, 65.0, 14.5));
                assert!(game.entity_pick(lp, entity, 3.0, false).is_none());
                move_to(game, lp, key, Vec3::new(5.5, 65.0, 0.5));
                // Looking straight down from the stand hits the top of its support.
                move_to(game, lp, key, Vec3::new(1.5, 65.0, 0.5));
                let _ = game.edit_actor(lp, key, |actor| {
                    let yaw = actor.base().yaw;
                    actor.set_rotation(yaw, 90.0);
                });
                let down = game.entity_pick(lp, entity, 3.0, false).unwrap();
                assert_eq!((down.block, down.face), ([1, 64, 0], BlockFace::Up));
                assert_near(down.location, [1.5, 65.0, 0.5]);
                // Looking down 45 degrees tilts the up vector forward.
                let _ = game.edit_actor(lp, key, |actor| {
                    let yaw = actor.base().yaw;
                    actor.set_rotation(yaw, 45.0);
                });
                assert_near(
                    game.entity_up_vector(lp, entity).unwrap(),
                    [
                        0.0,
                        std::f64::consts::FRAC_1_SQRT_2,
                        std::f64::consts::FRAC_1_SQRT_2,
                    ],
                );
                // Non-finite distances and stale handles return None.
                assert!(game.entity_pick(lp, entity, f64::NAN, false).is_none());
                assert!(game.entity_pick(lp, entity, f64::INFINITY, true).is_none());
                let stale = stale_ref(entity, 40);
                assert!(game.entity_pick(lp, stale, 3.0, false).is_none());
                assert!(game.entity_pick(lp, stale, 3.0, true).is_none());
                assert!(game.entity_on_block(lp, stale).is_none());
                assert!(game.entity_up_vector(lp, stale).is_none());
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn entity_pick_clips_fluids_and_signed_distances() {
        use crate::game::native_entity_refs::tests::with_game;
        use mod_api::BlockFace;
        use std::sync::Arc;
        use sunrise_level::chunk::Chunk;
        use sunrise_sim::mobs::Mob;
        with_game(|game| {
            game.with_turn(|game, lp| {
                // Fluid clips read the tag tables once the world has built them (`native_tag_items`).
                let root = tempfile::tempdir().unwrap();
                game.server
                    .session
                    .0
                    .set_lock(sunrise_sim::save::SessionLock::acquire(root.path()).unwrap());
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                let stone = game.block_state_id("minecraft:stone").unwrap();
                let flowing = game.block_state_id("minecraft:water[level=1]").unwrap();
                let shallow = game.block_state_id("minecraft:water[level=5]").unwrap();
                let kind = game
                    .res
                    .mob_types()
                    .get("minecraft:zombie")
                    .unwrap()
                    .clone();
                let mut mob = Mob::new(kind.clone(), 90.0);
                mob.head_yaw = 0.0;
                let (base, cold) =
                    admit_parts(41, "minecraft:zombie", Vec3::new(4.5, 65.0, 4.5), 90.0);
                game.admit_new_mob(lp, base, cold, mob);
                let entity = game.entity(lp, 41).unwrap();
                let eye_y = game.entity_eye_position(lp, entity).unwrap()[1];
                let y = eye_y.floor() as i32;
                // Decoy along body yaw (west) must not intercept a head-yaw (south) pick.
                lp.common.lv.world.set(2, y, 4, stone).unwrap();
                // Zombie eyes sit at +0.74 inside cell y: above shallow water (3/9) and below level=1 (7/9).
                lp.common.lv.world.set(4, y, 5, shallow).unwrap();
                lp.common.lv.world.set(4, y, 6, flowing).unwrap();
                lp.common.lv.world.set(4, y, 7, stone).unwrap();
                lp.common.lv.world.set(4, y, 2, stone).unwrap();

                let block_only = entity.pick(&game.at_ref(lp), 5.0, false).unwrap();
                assert!(!block_only.miss);
                assert_eq!(
                    (block_only.block, block_only.face),
                    ([4, y, 7], BlockFace::North)
                );

                let with_fluids = entity.pick(&game.at_ref(lp), 5.0, true).unwrap();
                assert!(!with_fluids.miss);
                assert_eq!(
                    (with_fluids.block, with_fluids.face),
                    ([4, y, 6], BlockFace::North)
                );

                // Signed negative distance casts backward along -head view vector.
                let backward = entity.pick(&game.at_ref(lp), -3.0, false).unwrap();
                assert!(!backward.miss);
                assert_eq!(
                    (backward.block, backward.face),
                    ([4, y, 2], BlockFace::South)
                );

                // GoalCx::r_entity_pick follows head_yaw rather than body yaw too.
                let mut goal_mob = Mob::new(kind, 90.0);
                goal_mob.head_yaw = 0.0;
                let mut goal_base =
                    admit_parts(41, "minecraft:zombie", Vec3::new(4.5, 65.0, 4.5), 90.0).0;
                let goal_synced = sunrise_sim::mobs::MobSyncedWork::for_mob(&goal_mob, None);
                let goal_entity =
                    EntityRef::new(entity.epoch(), entity.id(), mod_api::Incarnation::ENTITY);
                let goal_block = super::super::native_goal_ticks::test_goal_pick(
                    game,
                    lp,
                    &mut goal_mob,
                    &mut goal_base,
                    goal_synced.read(),
                    goal_entity,
                    5.0,
                    false,
                )
                .unwrap();
                assert_eq!(
                    (goal_block.block, goal_block.face),
                    ([4, y, 7], BlockFace::North)
                );
                let goal_fluid = super::super::native_goal_ticks::test_goal_pick(
                    game,
                    lp,
                    &mut goal_mob,
                    &mut goal_base,
                    goal_synced.read(),
                    goal_entity,
                    5.0,
                    true,
                )
                .unwrap();
                assert_eq!(
                    (goal_fluid.block, goal_fluid.face),
                    ([4, y, 6], BlockFace::North)
                );

                // Non-living entities keep entity yaw (west -> decoy stone at x=2).
                let (base, cold) =
                    admit_parts(43, "minecraft:marker", Vec3::new(4.5, eye_y, 4.5), 90.0);
                let at = base.position();
                let bounds = Aabb::new(at, Vec3::new(at.x + 1.0, at.y + 1.0, at.z + 1.0));
                let other = sunrise_gameplay_common::game::commands_common::OtherEntity {
                    size_answer: None,
                    attachment_lifetime: Default::default(),
                    id: 43,
                    kind: "minecraft:marker".to_owned(),
                    position: at,
                    yaw: 90.0,
                    pitch: 0.0,
                    interaction: None,
                    knot_check: None,
                };
                let family = sunrise_sim::store::entity_store::FamilyBody::for_kind(base.kind);
                crate::game::server_side::entity_io::admit_loaded_body(
                    game,
                    lp,
                    base,
                    cold,
                    bounds,
                    family,
                    &[],
                    true,
                    move |bodies, key| {
                        bodies.others.insert(key, other);
                    },
                )
                .unwrap();
                let marker = game.entity(lp, 43).unwrap();
                let marker_hit = marker.pick(&game.at_ref(lp), 5.0, false).unwrap();
                assert!(!marker_hit.miss);
                assert_eq!(
                    (marker_hit.block, marker_hit.face),
                    ([2, y, 4], BlockFace::East)
                );

                assert!(entity.pick(&game.at_ref(lp), f64::NAN, true).is_none());
                assert!(
                    entity
                        .pick(&game.at_ref(lp), f64::NEG_INFINITY, false)
                        .is_none()
                );
                let stale = stale_ref(entity, 41);
                assert!(stale.pick(&game.at_ref(lp), 5.0, false).is_none());
                assert!(stale.pick(&game.at_ref(lp), 5.0, true).is_none());
                game.server.session.0.clear_lock();
            });
        });
    }

    #[test]
    fn corners_are_lowest_then_highest() {
        let b = Aabb::new(Vec3::new(1.0, 2.0, 3.0), Vec3::new(4.0, 5.0, 6.0));
        assert_eq!(super::corners(b), [[1.0, 2.0, 3.0], [4.0, 5.0, 6.0]]);
    }

    #[test]
    #[ignore = "daily"]
    fn set_on_ground_refreshes_the_live_footprint_without_moving_the_body() {
        use crate::game::native_entity_refs::tests::{run_fresh_cases, with_game};
        use std::sync::Arc;
        use sunrise_core::position::BlockPos;
        use sunrise_items::items::ItemStack;
        use sunrise_level::chunk::Chunk;
        use sunrise_sim::{
            entities::{ArmorStand, ItemEntity},
            projectiles::{Projectile, ProjectileKind},
        };

        if run_fresh_cases(
            "game::server_side::native_entity_motion::tests::set_on_ground_refreshes_the_live_footprint_without_moving_the_body",
            "SUNRISE_GROUND_SETTER_CASE",
            &["support"],
        ) {
            return;
        }
        with_game(|game| {
            game.with_turn(|game, lp| {
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                let registry = game.pack.assets.registry;
                let snow = registry.default_state("minecraft:powder_snow").unwrap();
                let air = registry.default_state("minecraft:air").unwrap();
                let supported = [1, 64, 0];
                let under_feet = [0, 64, 0];
                lp.common.lv.world.set(1, 64, 0, snow).unwrap();
                // The feet are over air. Only the edge of this stand is over the snow.
                let position = Vec3::new(0.9, 65.0, 0.5);
                let velocity = Vec3::new(0.25, -0.125, 0.5);
                let mut stand = ArmorStand::new(position, 25.0);
                stand.ground.horizontal_collision = true;
                let (mut base, cold) = admit_parts(40, "minecraft:armor_stand", position, 25.0);
                base.velocity = velocity;
                base.fall_distance = 1.5;
                let key = game.admit_new_armor_stand(lp, base, cold, stand);
                let entity = game.entity(lp, 40).unwrap();
                assert_eq!(entity.set_on_ground(&mut game.at(lp), true), Ok(()));
                assert_eq!(entity.on_ground(&game.at_ref(lp)), Some(true));
                assert_eq!(entity.on_block(&game.at_ref(lp)), Some(under_feet));
                assert_eq!(entity.set_on_ground(&mut game.at(lp), false), Ok(()));
                lp.common
                    .lv
                    .bodies
                    .armor_stands
                    .get_mut(key)
                    .unwrap()
                    .equipment[2] = Some(ItemStack::new("minecraft:leather_boots", 1));
                assert_eq!(entity.set_on_ground(&mut game.at(lp), true), Ok(()));
                assert_eq!(entity.on_block(&game.at_ref(lp)), Some(supported));
                lp.common.lv.world.set(1, 64, 0, air).unwrap();
                assert_eq!(entity.set_on_ground(&mut game.at(lp), true), Ok(()));
                assert_eq!(entity.on_block(&game.at_ref(lp)), Some(supported));
                assert_eq!(entity.set_on_ground(&mut game.at(lp), true), Ok(()));
                assert_eq!(entity.on_block(&game.at_ref(lp)), Some(under_feet));
                assert_eq!(entity.on_ground(&game.at_ref(lp)), Some(true));
                lp.common.lv.world.set(1, 64, 0, snow).unwrap();
                assert_eq!(entity.set_on_ground(&mut game.at(lp), true), Ok(()));
                assert_eq!(entity.on_block(&game.at_ref(lp)), Some(supported));
                assert_eq!(entity.set_on_ground(&mut game.at(lp), false), Ok(()));
                assert_eq!(entity.on_block(&game.at_ref(lp)), Some(under_feet));
                let stand = lp.common.lv.bodies.armor_stands.get(key).unwrap();
                let base = lp.common.lv.store.base(key).unwrap();
                assert_eq!(stand.ground.supporting_block, None::<BlockPos>);
                assert!(!stand.ground.on_ground_no_blocks);
                assert!(stand.ground.horizontal_collision);
                assert_eq!(base.fall_distance, 1.5);
                assert_eq!(
                    (base.position(), base.velocity, base.yaw),
                    (position, velocity, 25.0)
                );
                let stale = stale_ref(entity, 40);
                assert_eq!(
                    stale.set_on_ground(&mut game.at(lp), true),
                    Err(mod_api::MoveWriteError::Stale)
                );
                assert_eq!(entity.on_ground(&game.at_ref(lp)), Some(false));

                // A scan with invalid bounds fails, but vanilla sets the flag before the query.
                let lost = Vec3::new(position.x, f64::INFINITY, position.z);
                let (base, cold) = admit_parts(43, "minecraft:armor_stand", lost, 25.0);
                game.admit_new_armor_stand(lp, base, cold, ArmorStand::new(lost, 25.0));
                let lost = game.entity(lp, 43).unwrap();
                assert_eq!(
                    lost.set_on_ground(&mut game.at(lp), true),
                    Err(mod_api::MoveWriteError::Unavailable)
                );
                assert_eq!(lost.on_ground(&game.at_ref(lp)), Some(true));

                // A fall over 2.5 blocks selects PowderSnowBlock's 0.9f-high shape.
                // Only the edge of either body overlaps the snow.
                let feet = Vec3::new(0.95, 64.0 + f64::from(0.9_f32), 0.5);
                let mut shot = Projectile::new(
                    ProjectileKind::Arrow {
                        base_damage: 2.0,
                        critical: false,
                        effect: None,
                    },
                    feet,
                    None,
                );
                shot.arrow.as_mut().unwrap().fall_distance = 3.0;
                let (base, _) = admit_parts(41, "minecraft:arrow", feet, 0.0);
                admit_body(game, lp, base, |bodies, key| {
                    bodies.projectiles.insert(key, shot);
                });
                let projectile = game.entity(lp, 41).unwrap();
                assert_eq!(projectile.on_ground(&game.at_ref(lp)), Some(false));
                assert_eq!(projectile.set_on_ground(&mut game.at(lp), true), Ok(()));
                assert_eq!(projectile.on_ground(&game.at_ref(lp)), Some(true));
                assert_eq!(projectile.on_block(&game.at_ref(lp)), Some(supported));
                assert_eq!(projectile.set_on_ground(&mut game.at(lp), false), Ok(()));
                assert_eq!(projectile.on_ground(&game.at_ref(lp)), Some(false));
                assert_eq!(projectile.on_block(&game.at_ref(lp)), Some(under_feet));

                let drop = ItemEntity::new(ItemStack::new("minecraft:stone", 1), feet, 0.0);
                let (mut base, _) = admit_parts(42, "minecraft:item", feet, 0.0);
                base.fall_distance = 3.0;
                admit_body(game, lp, base, |bodies, key| {
                    bodies.items.insert(key, drop);
                });
                let item = game.entity(lp, 42).unwrap();
                assert_eq!(item.set_on_ground(&mut game.at(lp), true), Ok(()));
                assert_eq!(item.on_block(&game.at_ref(lp)), Some(supported));
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn set_on_ground_follows_the_server_players_parked_and_acting_bodies() {
        use crate::game::native_entity_refs::tests::run_fresh_cases;
        use crate::game::native_guest_turn_tests::with_guests;
        use std::sync::Arc;
        use sunrise_gameplay_common::game::Dim;
        use sunrise_level::chunk::Chunk;

        if run_fresh_cases(
            "game::server_side::native_entity_motion::tests::set_on_ground_follows_the_server_players_parked_and_acting_bodies",
            "SUNRISE_GROUND_SETTER_PLAYER_CASE",
            &["players"],
        ) {
            return;
        }
        with_guests(|game| {
            game.with_turn(|game, lp| {
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                let registry = game.pack.assets.registry;
                let stone = registry.default_state("minecraft:stone").unwrap();
                let scaffolding = registry.default_state("minecraft:scaffolding").unwrap();
                assert!(game.entity(lp, 12).is_none(), "no body yet");
                crate::game::native_guest_turn_tests::admit_fixture_guests(game, lp, &[12]);
                let entity = game.entity(lp, 12).unwrap();
                game.as_player(lp, 12, |_, _| {}).unwrap();
                crate::game::native_guest_turn_tests::with_guest_body(game, 12, |body| {
                    body.body.set_position([0.9, 65.0, 0.5])
                });
                lp.common.lv.world.set(1, 64, 0, stone).unwrap();
                game.set_root_dim(lp, Dim::Nether).unwrap();
                // This level has no support at the guest's coordinates. The parked
                // Overworld under their footprint does.
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                assert_eq!(entity.set_on_ground(&mut game.at(lp), true), Ok(()));
                assert_eq!(entity.on_ground(&game.at_ref(lp)), Some(true));
                assert_eq!(entity.on_block(&game.at_ref(lp)), Some([1, 64, 0]));
                game.set_root_dim(lp, Dim::Overworld).unwrap();
                let hook = game
                    .as_player(lp, 12, |game, lp| {
                        assert_eq!(entity.on_ground(&game.at_ref(lp)), Some(true));
                        assert_eq!(entity.on_block(&game.at_ref(lp)), Some([1, 64, 0]));
                        assert_eq!(entity.set_on_ground(&mut game.at(lp), false), Ok(()));
                        assert_eq!(entity.on_ground(&game.at_ref(lp)), Some(false));
                        // The sneak callback runs after assigning the presence flag, before the body tick.
                        lp.common.lv.world.set(1, 64, 0, scaffolding).unwrap();
                        assert!(!lp.common.pl.player.as_ref().unwrap().shift_key_down);
                        lp.pl.presence.sneaking = true;
                        assert_eq!(entity.set_on_ground(&mut game.at(lp), true), Ok(()));
                        assert_eq!(entity.on_block(&game.at_ref(lp)), Some([0, 64, 0]));
                        lp.pl.presence.sneaking = false;
                        assert_eq!(entity.set_on_ground(&mut game.at(lp), true), Ok(()));
                        assert_eq!(entity.on_block(&game.at_ref(lp)), Some([1, 64, 0]));
                        assert_eq!(entity.set_on_ground(&mut game.at(lp), false), Ok(()));
                        lp.common.lv.world.set(1, 64, 0, stone).unwrap();

                        // The caster's live hook moves between the acting slot and the hub.
                        let hook_at = Vec3::new(0.95, 65.0, 0.5);
                        let hook_base =
                            admit_parts(900, "minecraft:fishing_bobber", hook_at, 0.0).0;
                        let mut cast =
                            sunrise_gameplay_common::game::fishing_common::Hook::remote(hook_at);
                        cast.owner_ref = Some(sunrise_sim::store::owner::EntityOwner::new(12));
                        game.spawn_fishing_hook(
                            lp,
                            hook_base,
                            sunrise_core::random::LegacyRandom::new(0),
                            cast,
                        )
                        .unwrap();
                        let hook = game.entity(lp, 900).unwrap();
                        assert_eq!(hook.set_on_ground(&mut game.at(lp), true), Ok(()));
                        assert_eq!(hook.on_block(&game.at_ref(lp)), Some([1, 64, 0]));
                        hook
                    })
                    .unwrap();
                assert_eq!(hook.on_ground(&game.at_ref(lp)), Some(true));
                assert_eq!(hook.on_block(&game.at_ref(lp)), Some([1, 64, 0]));
                assert_eq!(hook.set_on_ground(&mut game.at(lp), false), Ok(()));
                assert_eq!(hook.on_block(&game.at_ref(lp)), Some([0, 64, 0]));
                assert_eq!(entity.on_ground(&game.at_ref(lp)), Some(false));
                assert_eq!(entity.on_block(&game.at_ref(lp)), Some([0, 64, 0]));
                let host = game.server.lan.as_ref().unwrap();
                let view = game.server.players.by_conn(host, 12).unwrap().body_view();
                assert!(!view.body.on_ground());
                let ground = &view.body.motion().unwrap().ground;
                assert!(!ground.on_ground);
                assert_eq!(ground.supporting_block, None);
            });
        });
    }
}
