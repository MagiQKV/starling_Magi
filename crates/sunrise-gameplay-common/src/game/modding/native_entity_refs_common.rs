//! Dual-role entity and level handle lookups shared across server and client roles.

use crate::game::side_ops::world::ServerResident;
use crate::game::{
    collider_rays::{ClipData, ColliderRays},
    commands_common::Target,
};
use core::ops::ControlFlow;
use mod_api::{
    BlockFace, ClipBlock, ClipError, ClipFluid, ClipHit, ClipOutcome, CollisionContext,
    DimensionKey, EntityRayHit, EntityReadError, EntityRef, EntityTypeKey, Incarnation,
    LevelReadError, LevelRef, MobRef, PushReaction,
};
use sunrise_core::geometry::{Aabb, Vec3};
use sunrise_items::items::ItemStack;
use sunrise_sim::store::classes_generated::kind_spec;
use sunrise_sim::store::family::Family;
use sunrise_sim::store::key::EntityKey;
use sunrise_sim::store::occupant::ServerOccupant;
use sunrise_sim::store::query::{QueryControl, QueryHit, QueryRoute};

/// The collision context and powder-snow facts of the non-player body `key` of `target` in `bodies`.
pub fn body_support_collision<'a>(
    bodies: &'a crate::game::resident_state::LevelBodies,
    base: &'a sunrise_sim::store::base::EntityBase,
    key: EntityKey,
    target: Target,
    tags: &sunrise_items::items::EntityTypeTags,
) -> Option<(
    sunrise_world::collision_context::CollisionContext<'a>,
    Option<sunrise_level::collisions::PowderSnowSubject<'a>>,
)> {
    use super::entity::Entity;
    match target {
        Target::Mob(_) => bodies.mobs.get(key).map(|row| {
            let (context, subject) = row.support_collision(base, Some(tags));
            (context, Some(subject))
        }),
        Target::Item(_) => bodies
            .items
            .get(key)
            .map(|row| Entity::support_collision(row, base, tags)),
        Target::Orb(_) => bodies
            .orbs
            .get(key)
            .map(|row| Entity::support_collision(row, base, tags)),
        Target::Boat(_) => bodies
            .boats
            .get(key)
            .map(|row| Entity::support_collision(row, base, tags)),
        Target::Cart(_) => bodies
            .carts
            .get(key)
            .map(|row| Entity::support_collision(row, base, tags)),
        Target::Stand(_) => bodies
            .armor_stands
            .get(key)
            .map(|row| Entity::support_collision(row, base, tags)),
        Target::Tnt(_) => bodies
            .tnts
            .get(key)
            .map(|row| Entity::support_collision(row, base, tags)),
        Target::Falling(_) => bodies
            .falling
            .get(key)
            .map(|row| Entity::support_collision(row, base, tags)),
        Target::Projectile(_) => bodies
            .projectiles
            .get(key)
            .map(|row| Entity::support_collision(row, base, tags)),
        Target::Rocket(_) => bodies
            .rockets
            .get(key)
            .map(|row| Entity::support_collision(row, base, tags)),
        Target::Trident(_) => bodies
            .tridents
            .get(key)
            .map(|row| Entity::support_collision(row, base, tags)),
        Target::General(_) => bodies
            .general
            .get(key)
            .map(|row| Entity::support_collision(row, base, tags)),
        _ => None,
    }
}

/// The mod API face of an engine direction.
fn api_face(direction: sunrise_core::geometry::Direction) -> BlockFace {
    use sunrise_core::geometry::Direction;
    match direction {
        Direction::Down => BlockFace::Down,
        Direction::Up => BlockFace::Up,
        Direction::North => BlockFace::North,
        Direction::South => BlockFace::South,
        Direction::West => BlockFace::West,
        Direction::East => BlockFace::East,
    }
}

/// Vanilla's miss result of a ray from `from` to `to` (`BlockHitResult.miss`): the end point, its
/// floored block and the face nearest the way back to `from`.
pub fn miss_hit(from: [f64; 3], to: [f64; 3]) -> ClipHit {
    let [fx, fy, fz] = from;
    let [x, y, z] = to;
    ClipHit {
        miss: true,
        block: [x.floor() as i32, y.floor() as i32, z.floor() as i32],
        face: api_face(sunrise_core::geometry::Direction::approximate_nearest(
            Vec3::new(fx - x, fy - y, fz - z),
        )),
        location: to,
        inside: false,
        world_border: false,
    }
}

/// Where a level ray ended.
pub enum ClipRay {
    /// A hit, or vanilla's miss result when `miss` is set.
    Reached(ClipHit),
    /// The first cell the ray entered inside a column that is not loaded.
    Unloaded([i32; 3]),
}

/// The storage family of a store kind (`FAMILY_OF`); a kind past the vanilla table is `General` when the frozen catalog declares it, else a mod's `Projectile` (thrown or arrow type) or `Mob` (template-declared type).
pub fn store_family(kind: EntityTypeKey) -> Option<Family> {
    if let Some(spec) = kind_spec(kind) {
        return Some(spec.family);
    }
    if general_slot_of_type_key(kind).is_some() {
        return Some(Family::General);
    }
    let id = mod_api::__private::entity_type_name(kind)?;
    if sunrise_sim::projectiles::is_declared_thrown_id(id)
        || sunrise_sim::projectiles::is_declared_arrow_id(id)
    {
        Some(Family::Projectile)
    } else if sunrise_sim::lan::track::has_template(id) {
        Some(Family::Mob)
    } else {
        None
    }
}

/// The family of the resident body `key` holds: a mob or projectile body wins over its kind's table row (remote players, mod mobs and mod thrown projectiles have none that says so).
pub fn body_family(
    bodies: &crate::game::resident_state::LevelBodies,
    key: EntityKey,
    kind: EntityTypeKey,
) -> Option<Family> {
    if bodies.mobs.contains(key) {
        return Some(Family::Mob);
    }
    if bodies.projectiles.contains(key) {
        return Some(Family::Projectile);
    }
    store_family(kind)
}

/// The type id of a store kind: the vanilla table's, else the declared general type's, else the registered mod type's.
pub fn store_kind_id(kind: EntityTypeKey) -> Option<&'static str> {
    match kind_spec(kind) {
        Some(spec) => Some(spec.id),
        None => general_slot_of_type_key(kind)
            .map(|slot| crate::game::general::general_type_catalog().key(slot))
            .or_else(|| mod_api::__private::entity_type_name(kind)),
    }
}

/// The general catalog slot whose resolved registry key is `kind`.
pub fn general_slot_of_type_key(kind: EntityTypeKey) -> Option<usize> {
    let catalog = crate::game::general::general_type_catalog();
    (0..catalog.len()).find(|&slot| catalog.type_key(slot) == kind)
}

/// The handle incarnation for a server occupant (`ENTITY` for non-players, `BodyGuard` for players).
pub fn server_occupant_incarnation(occupant: ServerOccupant) -> Option<Incarnation> {
    match occupant {
        ServerOccupant::Entity(_) => Some(Incarnation::ENTITY),
        ServerOccupant::Player(body) => Incarnation::new(body.guard.get()),
    }
}

/// Whether `entity`'s incarnation matches the exact server occupant holding its wire id.
pub fn server_occupant_matches_incarnation(occupant: ServerOccupant, entity: EntityRef) -> bool {
    server_occupant_incarnation(occupant) == Some(entity.incarnation())
}

/// Walks the entities and dragon parts of a server level's store whose boxes meet `bounds`, in
/// `Level.getEntities` order, until `visit` breaks. `visit` gets the wire id and the key of the
/// store entry that holds the position (the dragon, for one of its parts).
pub fn visit_server_store_in(
    store: &sunrise_sim::store::entity_store::EntityStore<ServerOccupant>,
    bounds: Aabb,
    visit: &mut dyn FnMut(mod_api::EntityId, EntityKey) -> ControlFlow<()>,
) -> ControlFlow<()> {
    let mut flow = ControlFlow::Continue(());
    store.visit(bounds, QueryRoute::Untyped { except: None }, |hit| {
        let (id, key) = match hit {
            QueryHit::Occupant(occupant) => {
                match occupant
                    .entity_key()
                    .and_then(|key| store.base(key).map(|base| (base.id, key)))
                {
                    Some(found) => found,
                    None => return QueryControl::Continue,
                }
            }
            QueryHit::Part {
                dragon, part_id, ..
            } => (part_id, dragon),
        };
        if visit(id, key).is_break() {
            flow = ControlFlow::Break(());
            return QueryControl::Stop;
        }
        QueryControl::Continue
    });
    flow
}

impl crate::game::CommonGame<'_> {
    /// The name of a dimension's key.
    pub fn dimension_key_id(&self, key: DimensionKey) -> Option<&str> {
        mod_api::__private::dimension_id(key)
    }
}

pub trait NativeEntityRefsCommonGameExt1<'__sg>: crate::game::SideGame<'__sg> {
    /// What a handle names for a read that works on both sides.
    fn native_entity_read_target(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        entity: EntityRef,
    ) -> Option<Target> {
        self.native_entity_visit_target(lp, entity).ok()
    }

    /// The entity `id` as a handle for the `entity_*` methods.
    fn entity(&self, lp: &crate::game::Turn<Self::TurnSide>, id: u32) -> Option<EntityRef> {
        let entity = self.side_mint_entity(lp, id)?;
        let found = if self.is_logical_server() {
            self.native_entity_target(lp, entity)
                .is_some_and(|target| self.entity_target_accessible(lp, target))
        } else {
            self.native_entity_read_target(lp, entity).is_some()
                || self.side_native_client_tracked(entity).is_some()
        };
        found.then_some(entity)
    }

    /// Whether the entity is made of parts that are entities of their own (`Entity.isMultipartEntity`).
    fn entity_is_multipart(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        entity: EntityRef,
    ) -> Option<bool> {
        Some(matches!(
            self.native_entity_read_target(lp, entity)?,
            Target::Dragon(_)
        ))
    }

    /// `Entity.getPickResult` of the entity, on the side that holds it.
    fn entity_pick_result(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        entity: EntityRef,
    ) -> Option<ItemStack> {
        self.native_entity_read_target(lp, entity)?;
        self.pick_result_of(
            lp,
            crate::game::entity_ids::wire_entity_id(entity.id().get()),
        )
    }

    /// `IEntityExtension.getParts` in `EnderDragon.getSubEntities` order.
    fn entity_visit_parts(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        entity: EntityRef,
        visit: &mut dyn FnMut(EntityRef) -> ControlFlow<()>,
    ) -> Result<ControlFlow<()>, EntityReadError> {
        let Target::Dragon(id) = self.native_entity_visit_target(lp, entity)? else {
            return Ok(ControlFlow::Continue(()));
        };
        // Project the eight part handles together before calling the visitor on any of them.
        let mut parts = [entity; 8];
        for (offset, part) in (1..).zip(&mut parts) {
            *part = id
                .checked_add(offset)
                .and_then(|id| self.entity(lp, id))
                .ok_or(EntityReadError::Unavailable)?;
        }
        Ok(parts.into_iter().try_for_each(visit))
    }

    /// The level `dimension` (`minecraft:the_nether`) as a handle.
    fn level(&self, lp: &crate::game::Turn<Self::TurnSide>, dimension: &str) -> Option<LevelRef> {
        self.side_level(lp, dimension)
    }

    /// The client level in place as a handle.
    #[inline(always)]
    fn native_client_level(&self) -> Option<LevelRef> {
        self.side_native_client_level()
    }

    /// The key of the level in place: on a client the level it shows.
    fn native_level_key(&self, lp: &crate::game::Turn<Self::TurnSide>) -> DimensionKey {
        self.side_native_level_key(lp)
    }

    /// The current world on its owning side, as a handle for a native query.
    fn native_current_level(&self, lp: &crate::game::Turn<Self::TurnSide>) -> Option<LevelRef> {
        self.side_native_current_level(lp)
    }

    /// The entity's position (`Entity.position`); client displays use their committed tick pose.
    fn entity_position(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        entity: EntityRef,
    ) -> Option<[f64; 3]> {
        if self.native_lifecycle.epoch() == Some(entity.epoch())
            && let Some((id, position)) = self.native_lifecycle.entity_sections.write_position
            && id == entity.id().get()
        {
            return Some(position);
        }
        self.side_entity_position(lp, entity)
    }

    /// The block the entity's position is in (`Entity.blockPosition`).
    fn entity_block_position(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        entity: EntityRef,
    ) -> Option<[i32; 3]> {
        self.entity_position(lp, entity)
            .map(|p| p.map(|v| v.floor() as i32))
    }

    /// The box of a client's copy `id` of a non-mob entity at `position` (`Entity.getBoundingBox`).
    fn client_copy_box(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        id: u32,
        position: Vec3,
        vanilla: Aabb,
    ) -> Aabb {
        self.side_client_copy_box(lp, id, position, vanilla)
    }

    /// The world whose chunks, blocks and light `level` reads on this side.
    fn native_level_view_world<'a>(
        &'a self,
        lp: &'a crate::game::Turn<Self::TurnSide>,
        level: LevelRef,
    ) -> Option<&'a sunrise_level::world::World> {
        self.side_level_view_world(lp, level)
    }

    /// The block state ID at `pos` (`Level.getBlockState`).
    fn level_block_state(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        level: LevelRef,
        pos: [i32; 3],
    ) -> Option<sunrise_world::registry::BlockStateId> {
        let world = self.native_level_view_world(lp, level)?;
        let [x, y, z] = pos;
        world.is_loaded_at(x, y, z).then(|| world.block(x, y, z))
    }

    /// The stored light of one layer at `pos` (`BlockAndLightGetter.getBrightness`), 0 to 15.
    fn level_brightness(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        level: LevelRef,
        layer: mod_api::LightLayer,
        pos: [i32; 3],
    ) -> Option<i32> {
        let world = self.native_level_view_world(lp, level)?;
        world
            .is_loaded_at(pos[0], pos[1], pos[2])
            .then(|| crate::game::native_world_read_common::world_brightness(world, layer, pos))
    }

    /// Read the mod-published connection group at `pos`.
    fn level_connection_group(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        level: LevelRef,
        pos: [i32; 3],
    ) -> Result<Option<u64>, mod_api::LevelReadError> {
        let world = self.native_level_view_world(lp, level).ok_or_else(|| {
            if self.side_level_handle_current(lp, level) {
                mod_api::LevelReadError::Unavailable
            } else {
                mod_api::LevelReadError::Stale
            }
        })?;
        Ok(world.connection_group(pos[0], pos[1], pos[2]))
    }

    /// Read the mod-published appearance at `pos` (the connection group's cell), or `Ok(None)`
    /// when unset, unloaded, or out of height. A state the API cannot name reads as unset.
    fn level_appearance(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        level: LevelRef,
        pos: [i32; 3],
    ) -> Result<Option<mod_api::Appearance>, mod_api::LevelReadError> {
        use super::api_values::TryIntoApi as _;
        let world = self.native_level_view_world(lp, level).ok_or_else(|| {
            if self.side_level_handle_current(lp, level) {
                mod_api::LevelReadError::Unavailable
            } else {
                mod_api::LevelReadError::Stale
            }
        })?;
        Ok(world
            .connection_cell(pos[0], pos[1], pos[2])
            .appearance
            .and_then(|appearance| {
                Some(mod_api::Appearance {
                    state: sunrise_world::registry::BlockStateId(appearance.state)
                        .try_into_api()
                        .ok()?,
                    faces: appearance.faces,
                })
            }))
    }

    fn level_get_enchant_power_bonus(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        level: LevelRef,
        pos: [i32; 3],
        state: sunrise_world::registry::BlockStateId,
        table_pos: [i32; 3],
    ) -> Result<f32, mod_api::LevelReadError> {
        use mod_api::LevelReadError;
        use sunrise_core::position::BlockPos;
        if self.native_level_view_world(lp, level).is_none() {
            return Err(if self.side_level_handle_current(lp, level) {
                LevelReadError::Unavailable
            } else {
                LevelReadError::Stale
            });
        }
        self.enchant_power(
            lp,
            Some(level),
            state,
            BlockPos::new(pos[0], pos[1], pos[2]),
            BlockPos::new(table_pos[0], table_pos[1], table_pos[2]),
        )
        .ok_or(LevelReadError::Unavailable)
    }

    /// `LevelRef::clip`: a ray against collider, outline or visual shapes and fluids
    /// (`BlockGetter.clip` / `BlockGetter.clipWithInteractionOverride`) in the resident world
    /// `native_level_view_world` reads. See [`Self::level_clip_ray`].
    fn level_clip(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        level: LevelRef,
        from: [f64; 3],
        to: [f64; 3],
        blocks: ClipBlock,
        fluids: ClipFluid,
        context: CollisionContext,
    ) -> Result<ClipOutcome, ClipError> {
        Ok(
            match self.level_clip_ray(lp, level, from, to, blocks, fluids, context)? {
                ClipRay::Reached(hit) if hit.miss => ClipOutcome::Miss,
                ClipRay::Reached(hit) => ClipOutcome::Hit(hit),
                ClipRay::Unloaded(at) => ClipOutcome::Unloaded { at },
            },
        )
    }

    /// Run a ray with no traversal cell cap or length limit against shapes and fluids.
    fn level_clip_ray(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        level: LevelRef,
        from: [f64; 3],
        to: [f64; 3],
        blocks: ClipBlock,
        fluids: ClipFluid,
        context: CollisionContext,
    ) -> Result<ClipRay, ClipError> {
        use sunrise_world::collision_context::CollisionContext as ShapeContext;
        if !from.iter().chain(&to).all(|v| v.is_finite()) {
            return Err(ClipError::NonFiniteRay);
        }
        let world = self
            .native_level_view_world(lp, level)
            .ok_or(ClipError::StaleLevel)?;
        match context {
            CollisionContext::Empty => self.clip_in_world(
                world,
                (from, to),
                (blocks, fluids),
                ShapeContext::empty(false),
                None,
            ),
            CollisionContext::Entity(entity) => self
                .with_clip_entity(lp, entity, |shape_context, subject| {
                    self.clip_in_world(world, (from, to), (blocks, fluids), shape_context, subject)
                })
                .ok_or(ClipError::StaleLevel)?,
            _ => Err(ClipError::StaleLevel),
        }
    }

    /// `LevelRef::visit_state_collision`: the collision boxes a proposed state has at `pos` for `context`.
    fn level_visit_state_collision(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        level: LevelRef,
        state: sunrise_world::registry::BlockStateId,
        pos: [i32; 3],
        context: CollisionContext,
        visit: &mut dyn FnMut([f64; 6]) -> ControlFlow<()>,
    ) -> Result<ControlFlow<()>, LevelReadError> {
        use sunrise_level::collisions::{PowderSnowSubject, SceneCollisions};
        use sunrise_world::collision_context::CollisionContext as ShapeContext;
        let world = if self.is_logical_server() {
            self.native_level_world_result(lp, level)?
        } else {
            self.side_client_view_world_result(lp, level)?
        };
        let [x, y, z] = pos;
        if !world.loaded(x, z) || !world.shape.contains_y(y) {
            return Err(LevelReadError::Unavailable);
        }
        let shape_for = |context: ShapeContext<'_>, subject: Option<PowderSnowSubject<'_>>| {
            let mut scene = SceneCollisions {
                world,
                binding: self.collision,
                subject,
            };
            self.collision
                .collision_shape_with_context(
                    &mut scene,
                    state,
                    sunrise_core::position::BlockPos::new(x, y, z),
                    &context,
                )
                .map_err(|_| LevelReadError::Unavailable)
        };
        let shape = match context {
            CollisionContext::Empty => shape_for(ShapeContext::empty(false), None)?,
            CollisionContext::Entity(entity) => {
                self.with_level_clip_entity(lp, level, entity, shape_for)??
            }
            _ => return Err(LevelReadError::Unavailable),
        };
        for bounds in shape.boxes() {
            let (min, max) = (bounds.min_position(), bounds.max_position());
            if visit([min.x, min.y, min.z, max.x, max.y, max.z]).is_break() {
                return Ok(ControlFlow::Break(()));
            }
        }
        Ok(ControlFlow::Continue(()))
    }

    /// Hand `f` the collision facts of the body `entity` names in `level`, read from that level's own bodies:
    /// `Stale` for a retired handle, `Unavailable` for a live body of another level or one this turn cannot read.
    fn with_level_clip_entity<R>(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        level: LevelRef,
        entity: EntityRef,
        f: impl FnOnce(
            sunrise_world::collision_context::CollisionContext<'_>,
            Option<sunrise_level::collisions::PowderSnowSubject<'_>>,
        ) -> R,
    ) -> Result<R, LevelReadError> {
        let refusal = |error| match error {
            EntityReadError::Stale => LevelReadError::Stale,
            _ => LevelReadError::Unavailable,
        };
        let in_level = |entity| {
            self.entity_level(lp, entity)
                .is_some_and(|there| there.dimension() == level.dimension())
        };
        if !self.is_logical_server() {
            self.native_entity_visit_target(lp, entity)
                .map_err(refusal)?;
            if !in_level(entity) {
                return Err(LevelReadError::Unavailable);
            }
            return self
                .with_clip_entity(lp, entity, f)
                .ok_or(LevelReadError::Stale);
        }
        let (target, resident) = self
            .resolve_server_entity_in(lp, entity, level.dimension())
            .map_err(refusal)?;
        // Players are server-wide records, so the resolver's dimension check skips them: the level their body is in decides.
        if matches!(target, Target::Player | Target::Guest(_))
            && resident
                .as_ref()
                .is_none_or(|resident| resident.dim.key() != level.dimension())
        {
            return Err(LevelReadError::Unavailable);
        }
        if level.dimension() == lp.common.lv.dim().key() {
            return self
                .with_clip_entity(lp, entity, f)
                .ok_or(LevelReadError::Stale);
        }
        if let Some(body) = self.side_native_player_body(lp, target) {
            let context = sunrise_sim::motion::player_context(
                entity.id().get(),
                body.position.y,
                body.shift_key_down,
                body.main_hand.as_deref(),
            );
            return Ok(f(context, Some(body.powder_snow_subject())));
        }
        let resident = resident.ok_or(LevelReadError::Unavailable)?;
        let tags = &self.items().entity_type_tags;
        <Self::State as crate::game::side_ops::world::SideOps>::side_parked_collision(
            self, &resident, tags, f,
        )
        .ok_or(LevelReadError::Unavailable)
    }

    /// Hand `f` the collision context and powder-snow facts of the entity a handle names.
    fn with_clip_entity<R>(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        entity: EntityRef,
        f: impl FnOnce(
            sunrise_world::collision_context::CollisionContext<'_>,
            Option<sunrise_level::collisions::PowderSnowSubject<'_>>,
        ) -> R,
    ) -> Option<R> {
        let target = self.native_entity_read_target(lp, entity)?;
        if let Some(body) = self.side_native_player_body(lp, target) {
            let context = sunrise_sim::motion::player_context(
                entity.id().get(),
                body.position.y,
                body.shift_key_down,
                body.main_hand.as_deref(),
            );
            return Some(f(context, Some(body.powder_snow_subject())));
        }
        let tags = &self.items().entity_type_tags;
        let bodies = &lp.common.lv.bodies;
        let support = self.side_entity_key(lp, entity).and_then(|key| {
            let base = self.side_entity_base(lp, key)?;
            body_support_collision(bodies, base, key, target, tags)
        });
        if let Some((context, subject)) = support {
            return Some(f(context, subject));
        }
        let [x, y, z] = self.entity_position(lp, entity)?;
        Some(f(
            sunrise_sim::motion::BodyMotion::entity_context(entity.id().get(), Vec3::new(x, y, z)),
            None,
        ))
    }

    /// The ray itself, over `world` with `context` and the colliding entity's `subject`.
    fn clip_in_world(
        &self,
        world: &sunrise_level::world::World,
        (from, to): ([f64; 3], [f64; 3]),
        (blocks, fluids): (ClipBlock, ClipFluid),
        context: sunrise_world::collision_context::CollisionContext<'_>,
        subject: Option<sunrise_level::collisions::PowderSnowSubject<'_>>,
    ) -> Result<ClipRay, ClipError> {
        use sunrise_level::collisions::SceneCollisions;
        use sunrise_sim::motion::clip_world_with_fluids;
        use sunrise_world::world_ray::{RayBlockMode, RayError, RayFluidMode};
        let tables = crate::game::native_block_tables::BlockTables::of(self.common());
        let rays = ColliderRays {
            scene: SceneCollisions {
                world,
                binding: self.collision,
                subject,
            },
            context,
            clip_data: Some(ClipData {
                facts: self.res.facts(),
                behaviours: self.res.behaviours(),
                tables: &tables,
                registry: self.pack.assets.registry,
            }),
            report_unloaded: true,
        };
        let mode = match blocks {
            ClipBlock::Collider => RayBlockMode::Collider,
            ClipBlock::Outline => RayBlockMode::Outline,
            ClipBlock::Visual => RayBlockMode::Visual,
            _ => unreachable!("ClipBlock: unhandled variant"),
        };
        let fluid = match fluids {
            ClipFluid::None => RayFluidMode::None,
            ClipFluid::SourceOnly => RayFluidMode::SourceOnly,
            ClipFluid::Any => RayFluidMode::Any,
            ClipFluid::Water => RayFluidMode::Water,
            _ => unreachable!("ClipFluid: unhandled variant"),
        };
        let tags = if fluid == RayFluidMode::None {
            None
        } else {
            Some(self.native_tag_items().ok_or(ClipError::StaleLevel)?)
        };
        let result = clip_world_with_fluids(
            rays,
            world,
            Vec3::new(from[0], from[1], from[2]),
            Vec3::new(to[0], to[1], to[2]),
            mode,
            fluid,
            usize::MAX,
            || {
                let fluid_resources = &self.res.motion().fluids;
                sunrise_sim::motion::FluidClip {
                    states: fluid_resources.states(),
                    items: tags.expect("fluid clip closure only runs for non-None fluid mode"),
                    shapes: &fluid_resources.shapes,
                }
            },
        );
        let result = match result {
            Ok(result) => result,
            Err(RayError::World(error)) => {
                return match error.get_ref().and_then(|source| {
                    source.downcast_ref::<crate::game::collider_rays::UnloadedColumn>()
                }) {
                    Some(crate::game::collider_rays::UnloadedColumn(at)) => {
                        Ok(ClipRay::Unloaded([at.x, at.y, at.z]))
                    }
                    None => Err(ClipError::StaleLevel),
                };
            }
            Err(RayError::Traversal(_)) => return Err(ClipError::NonFiniteRay),
        };
        if result.miss {
            return Ok(ClipRay::Reached(miss_hit(from, to)));
        }
        let h = result.hit;
        Ok(ClipRay::Reached(ClipHit {
            miss: false,
            block: [h.block.x, h.block.y, h.block.z],
            face: api_face(h.direction),
            location: [h.location.x, h.location.y, h.location.z],
            inside: h.inside,
            world_border: false,
        }))
    }

    /// Visit intersecting, readable entities in `Level.getEntities` query order.
    fn level_visit_entities_in(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        level: LevelRef,
        min: [f64; 3],
        max: [f64; 3],
        visit: &mut dyn FnMut(EntityRef) -> core::ops::ControlFlow<()>,
    ) -> Result<core::ops::ControlFlow<()>, mod_api::LevelReadError> {
        self.side_level_visit_entities_in(lp, level, min, max, visit)
    }

    /// Where `entity` is resident now (`EntityPartState` / `EntityResidency`).
    fn entity_residency(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        entity: EntityRef,
    ) -> mod_api::EntityResidency {
        self.side_entity_residency(lp, entity)
    }

    /// The exact current body of `player` (`EntitiesBackend::player_body`).
    fn player_body(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        player: mod_api::PlayerRef,
    ) -> Option<mod_api::PlayerBodyRef> {
        self.side_player_body(lp, player)
    }

    /// The entity's type (`Entity.getType`): `minecraft:zombie`. API 373.
    fn entity_kind(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        entity: EntityRef,
    ) -> Option<mod_api::EntityTypeKey> {
        self.side_entity_kind(lp, entity)
    }

    /// The level the entity is in (`Entity.level`).
    fn entity_level(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        entity: EntityRef,
    ) -> Option<LevelRef> {
        self.side_entity_level(lp, entity)
    }

    /// The entity's bounding box (`Entity.getBoundingBox`).
    fn entity_bounding_box(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        entity: EntityRef,
    ) -> Option<[[f64; 3]; 2]> {
        self.side_entity_bounding_box(lp, entity)
    }

    /// The entity's velocity in blocks per tick (`Entity.getDeltaMovement`).
    fn entity_delta_movement(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        entity: EntityRef,
    ) -> Option<[f64; 3]> {
        self.side_entity_delta_movement(lp, entity)
    }

    /// The entity's eye height above its feet (`Entity.getEyeHeight`).
    fn entity_eye_height(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        entity: EntityRef,
    ) -> Option<f64> {
        self.side_entity_eye_height(lp, entity)
    }

    /// The entity's eye position (`Entity.getEyePosition`).
    fn entity_eye_position(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        entity: EntityRef,
    ) -> Option<[f64; 3]> {
        let [x, y, z] = self.entity_position(lp, entity)?;
        Some([x, y + self.entity_eye_height(lp, entity)?, z])
    }

    /// Whether the entity is holding its shift key down (`Entity.isShiftKeyDown`).
    fn entity_is_shift_key_down(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        entity: EntityRef,
    ) -> Option<bool> {
        self.side_entity_is_shift_key_down(lp, entity)
    }

    /// The entity's main hand (`LivingEntity.getMainArm` / `HumanoidArm`).
    fn entity_main_arm(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        entity: EntityRef,
    ) -> Option<mod_api::MainHand> {
        self.side_entity_main_arm(lp, entity)
    }

    /// The entity as a living entity (`LivingEntity`), or None for another kind or a stale handle.
    fn living(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        entity: EntityRef,
    ) -> Option<mod_api::LivingRef> {
        let living = mod_api::LivingRef::new(entity);
        self.native_living_read_target(lp, living).map(|_| living)
    }

    /// Resolve a living entity handle for reads on either side.
    fn native_living_read_target(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        living: mod_api::LivingRef,
    ) -> Option<Target> {
        self.side_living_read_target(lp, living)
    }

    /// Computed value of `attribute` on `living`.
    fn living_attribute_value(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        living: mod_api::LivingRef,
        attribute: &str,
    ) -> Option<f64> {
        self.side_living_attribute_value(lp, living, attribute)
    }

    /// Equipment stack held in `slot` on `living`.
    fn living_equipment_stack<'a>(
        &'a self,
        lp: &'a crate::game::Turn<Self::TurnSide>,
        living: mod_api::LivingRef,
        slot: mod_api::EquipmentSlot,
    ) -> Option<sunrise_sim::mobs::finalize::EquipmentRead<'a>> {
        self.side_living_equipment_stack(lp, living, slot)
    }
}
impl<'__sg, G: crate::game::SideGame<'__sg>> NativeEntityRefsCommonGameExt1<'__sg> for G {}

pub trait NativeEntityRefsCommonGameExt2<'__sg>: crate::game::SideGame<'__sg> {
    /// The id of the entity `t` rides, if it rides one.
    fn native_vehicle_id(&self, lp: &crate::game::Turn<Self::TurnSide>, t: Target) -> Option<u32> {
        match t {
            Target::Player => self.side_player_vehicle(lp),
            Target::Guest(conn) => self.side_guest_vehicle(lp, conn),
            Target::Mob(id) => self.side_entity_vehicle(lp, id),
            Target::General(id) => {
                let key = self.side_entity_key(lp, self.side_mint_entity(lp, id)?)?;
                self.side_entity_base(lp, key)
                    .filter(|base| !base.is_removed())?;
                lp.common.lv.bodies.general.get(key)?;
                let store = &lp.common.lv.store;
                let ServerOccupant::Entity(vehicle) =
                    store.riding().vehicle_of(ServerOccupant::Entity(key))?
                else {
                    return None;
                };
                Some(store.base(vehicle)?.id.get())
            }
            _ => None,
        }
    }
}
impl<'__sg, G: crate::game::SideGame<'__sg>> NativeEntityRefsCommonGameExt2<'__sg> for G {}

pub trait NativeEntityRefsCommonGameExt3<'__sg>: crate::game::SideGame<'__sg> {
    fn native_kind_for_physical_read<'a>(
        &'a self,
        lp: &'a crate::game::Turn<Self::TurnSide>,
        entity: EntityRef,
        target: Option<Target>,
    ) -> Option<&'a str>
    where
        '__sg: 'a,
    {
        match target {
            Some(target) => self.native_entity_kind_name(lp, target),
            None => self
                .side_native_client_tracked(entity)
                .map(|(kind, _)| kind)
                .or_else(|| {
                    (self.native_lifecycle.epoch() == Some(entity.epoch())
                        && entity.incarnation() == Incarnation::ENTITY)
                        .then_some(())?;
                    self.mob_in_other_level(lp, entity.id().get())
                        .map(|(_, mob)| mob.kind.id.as_str())
                }),
        }
    }
}
impl<'__sg, G: crate::game::SideGame<'__sg>> NativeEntityRefsCommonGameExt3<'__sg> for G {}

pub trait NativeEntityRefsCommonGameExt4<'__sg>: crate::game::SideGame<'__sg> {
    fn native_entity_kind_key(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        target: Target,
    ) -> Option<EntityTypeKey> {
        // A living entity's type key was resolved with the accepted resources; other kinds
        // resolve their name.
        let keys = self.res.living_type_keys();
        match target {
            Target::Player | Target::Guest(_) => keys.player,
            Target::Mob(id) => {
                let key = self.side_entity_key(lp, self.side_mint_entity(lp, id)?)?;
                Some(self.side_entity_base(lp, key)?.kind)
            }
            Target::Stand(_) => keys.armor_stand,
            Target::Dragon(_) | Target::DragonPart(_) => keys.ender_dragon,
            target => mod_api::__private::resolved_entity_type_key(
                self.native_entity_kind_name(lp, target)?,
            ),
        }
    }

    fn native_entity_kind_name<'__loan>(
        &'__loan self,
        lp: &'__loan crate::game::Turn<Self::TurnSide>,
        target: Target,
    ) -> Option<&'__loan str>
    where
        '__sg: '__loan,
    {
        Some(match target {
            Target::Player | Target::Guest(_) => super::native_living_body::PLAYER,
            Target::Mob(id) => {
                let key = self.side_entity_key(lp, self.side_mint_entity(lp, id)?)?;
                super::native_living_body::body_kind_name(sunrise_sim::health::LivingBody::Mob(
                    lp.common.lv.bodies.mobs.get(key)?,
                    self.side_entity_base(lp, key)?,
                    self.side_mob_synced(lp, key)?,
                ))
            }
            Target::Item(_) => "minecraft:item",
            Target::Orb(_) => "minecraft:experience_orb",
            Target::Projectile(id) => {
                let key = self.side_entity_key(lp, self.side_mint_entity(lp, id)?)?;
                lp.common.lv.bodies.projectiles.get(key)?.entity_type()
            }
            Target::Stand(_) => super::native_living_body::ARMOR_STAND,
            Target::General(id) => {
                let key = self.side_entity_key(lp, self.side_mint_entity(lp, id)?)?;
                crate::game::general::general_type_catalog()
                    .key(lp.common.lv.bodies.general.get(key)?.type_slot)
            }
            Target::Frame(id) => {
                let key = self
                    .side_mint_entity(lp, id)
                    .and_then(|entity| self.side_entity_key(lp, entity));
                if key
                    .and_then(|key| lp.common.lv.bodies.item_frames.get(key))
                    .is_some_and(|frame| frame.glow)
                {
                    "minecraft:glow_item_frame"
                } else {
                    "minecraft:item_frame"
                }
            }
            Target::Painting(_) => "minecraft:painting",
            Target::Boat(id) => {
                let key = self.side_entity_key(lp, self.side_mint_entity(lp, id)?)?;
                lp.common.lv.bodies.boats.get(key)?.entity_type_name()
            }
            Target::Cart(id) => {
                let key = self.side_entity_key(lp, self.side_mint_entity(lp, id)?)?;
                lp.common.lv.bodies.carts.get(key)?.kind.id()
            }
            Target::Other(id) => crate::game::side_ops::player::SideOps::side_other_entity_kind(
                self.side_state(),
                lp,
                id,
            )?,
            Target::Crystal(_) => "minecraft:end_crystal",
            Target::Dragon(_) | Target::DragonPart(_) => super::native_living_body::ENDER_DRAGON,
            Target::Tnt(_) => "minecraft:tnt",
            Target::Cushion(_) => "minecraft:cushion",
            Target::Falling(_) => "minecraft:falling_block",
            Target::Rocket(_) => "minecraft:firework_rocket",
            Target::Trident(_) => "minecraft:trident",
            Target::Fangs(_) => "minecraft:evoker_fangs",
            Target::Spawner(_) => "minecraft:ominous_item_spawner",
            Target::Cloud(_) => "minecraft:area_effect_cloud",
            Target::Bolt(_) => "minecraft:lightning_bolt",
            Target::Hook(_) => "minecraft:fishing_bobber",
            Target::Knot(_) => "minecraft:leash_knot",
            Target::Eye(_) => "minecraft:eye_of_ender",
        })
    }

    /// `Entity.getPistonPushReaction`; only the armor stand's override depends on instance state.
    fn entity_piston_push_reaction(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        entity: EntityRef,
    ) -> Result<Option<PushReaction>, LevelReadError> {
        use super::api_values::api_push_reaction;
        use super::entity::{Entity, MOB_PISTON_PUSH_REACTION};
        use super::general::general_type_catalog;

        let target = self.native_entity_read_target(lp, entity);
        let bodies = &lp.common.lv.bodies;
        let reaction = match (target, self.side_entity_key(lp, entity)) {
            (Some(Target::Mob(_)), Some(key)) => {
                bodies.mobs.get(key).map(|_| MOB_PISTON_PUSH_REACTION)
            }
            (Some(Target::Item(_)), Some(key)) => {
                bodies.items.get(key).map(Entity::get_piston_push_reaction)
            }
            (Some(Target::Orb(_)), Some(key)) => {
                bodies.orbs.get(key).map(Entity::get_piston_push_reaction)
            }
            (Some(Target::Boat(_)), Some(key)) => {
                bodies.boats.get(key).map(Entity::get_piston_push_reaction)
            }
            (Some(Target::Cart(_)), Some(key)) => {
                bodies.carts.get(key).map(Entity::get_piston_push_reaction)
            }
            (Some(Target::Stand(_)), Some(key)) => bodies
                .armor_stands
                .get(key)
                .map(Entity::get_piston_push_reaction),
            (Some(Target::Tnt(_)), Some(key)) => {
                bodies.tnts.get(key).map(Entity::get_piston_push_reaction)
            }
            (Some(Target::Falling(_)), Some(key)) => bodies
                .falling
                .get(key)
                .map(Entity::get_piston_push_reaction),
            (Some(Target::Projectile(_)), Some(key)) => bodies
                .projectiles
                .get(key)
                .map(Entity::get_piston_push_reaction),
            (Some(Target::Rocket(_)), Some(key)) => bodies
                .rockets
                .get(key)
                .map(Entity::get_piston_push_reaction),
            (Some(Target::Trident(_)), Some(key)) => bodies
                .tridents
                .get(key)
                .map(Entity::get_piston_push_reaction),
            (Some(Target::General(_)), Some(key)) => bodies
                .general
                .get(key)
                .map(Entity::get_piston_push_reaction),
            _ => None,
        };
        if let Some(reaction) = reaction {
            return Ok(Some(api_push_reaction(reaction)));
        }
        if let Some(slot) = self.side_native_client_general_type_slot(entity) {
            // A tracked general row has no Entity body; both sides use its declared type.
            let reaction = general_type_catalog().piston_push_reaction(slot);
            return Ok(Some(api_push_reaction(reaction)));
        }
        if target.is_none()
            && self.native_lifecycle.epoch() == Some(entity.epoch())
            && entity.incarnation() == Incarnation::ENTITY
            && self.mob_in_other_level(lp, entity.id().get()).is_some()
        {
            return Ok(Some(api_push_reaction(MOB_PISTON_PUSH_REACTION)));
        }
        Ok(self
            .native_kind_for_physical_read(lp, entity, target)
            .map(|kind| match kind {
                // These kinds have no Entity body for the engine's piston to push.
                "minecraft:marker"
                | "minecraft:interaction"
                | "minecraft:block_display"
                | "minecraft:item_display"
                | "minecraft:text_display"
                | "minecraft:area_effect_cloud"
                | "minecraft:ominous_item_spawner" => PushReaction::IgnoreEntity,
                _ => PushReaction::PushPull,
            }))
    }

    fn entity_is_hanging(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        entity: EntityRef,
    ) -> Result<Option<bool>, LevelReadError> {
        Ok(self
            .native_kind_for_physical_read(lp, entity, self.native_entity_read_target(lp, entity))
            .map(|kind| {
                matches!(
                    kind,
                    "minecraft:painting" | "minecraft:item_frame" | "minecraft:glow_item_frame"
                )
            }))
    }
}
impl<'__sg, G: crate::game::SideGame<'__sg>> NativeEntityRefsCommonGameExt4<'__sg> for G {}

/// `ProjectileUtil.getEntityHitResult`'s test on a candidate: grow its box and clip it
/// against the segment. A segment starting inside the grown box finds no entry (`AABB.clip`).
pub fn clip_entity_ray(
    start: Vec3,
    end: Vec3,
    padding: Vec3,
    entity: EntityRef,
    [lo, hi]: [[f64; 3]; 2],
) -> Option<(EntityRayHit, f64)> {
    let grown = Aabb::new(
        Vec3::new(lo[0], lo[1], lo[2]),
        Vec3::new(hi[0], hi[1], hi[2]),
    )
    .inflate(padding);
    let location = grown.clip(start, end)?.components();
    let from = start.components();
    let distance_squared = (0..3).map(|i| (location[i] - from[i]).powi(2)).sum::<f64>();
    Some((
        EntityRayHit {
            entity,
            location,
            distance: distance_squared.sqrt(),
        },
        distance_squared,
    ))
}

pub trait NativeEntityRefsCommonGameExt5<'__sg>: crate::game::SideGame<'__sg> {
    /// What a handle names now, or None for a stale or foreign one.
    fn native_entity_target(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        entity: EntityRef,
    ) -> Option<Target> {
        self.native_entity_target_with_location(lp, entity)
            .map(|(target, _)| target)
    }

    /// The server entity read boundary, distinguishing absent handles from parked bodies.
    fn native_server_entity_target(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        entity: EntityRef,
    ) -> Result<Target, EntityReadError> {
        self.resolve_server_entity_in(lp, entity, lp.common.lv.dim().key())
            .map(|(target, _)| target)
    }

    /// Resolve a server handle in `dimension`, distinguishing stale handles from unavailable ones.
    fn resolve_server_entity_in(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        entity: EntityRef,
        dimension: DimensionKey,
    ) -> Result<(Target, Option<ServerResident>), EntityReadError> {
        if !self.is_logical_server() {
            return Err(EntityReadError::Unavailable);
        }
        if self.native_lifecycle.epoch() != Some(entity.epoch())
            || crate::game::Side::held_out(self.side_state()).contains(&entity.id().get())
        {
            return Err(EntityReadError::Stale);
        }
        let Some(resident) =
            <Self::State as crate::game::side_ops::world::SideOps>::side_server_resident_entity(
                lp,
                self,
                entity.id().get(),
            )
        else {
            // A lifecycle event lends the body without admitting it to the level.
            let conn = self
                .player_state
                .cloning_players
                .iter()
                .rev()
                .find(|player| player.entity == Some(entity.id().get()))
                .ok_or(EntityReadError::Stale)?
                .conn;
            if self.side_mint_entity(lp, entity.id().get()) != Some(entity) {
                return Err(EntityReadError::Stale);
            }
            return if crate::game::Side::actor_conn(self.side_state()) == Some(conn) {
                Ok((Target::Player, None))
            } else if crate::game::Side::conn_in_action(self.side_state(), conn) {
                Err(EntityReadError::Unavailable)
            } else {
                Ok((Target::Guest(conn), None))
            };
        };
        if !server_occupant_matches_incarnation(resident.occupant, entity) {
            return Err(EntityReadError::Stale);
        }
        // Players are server-wide records; body operations keep the current-level domain.
        if !matches!(resident.target, Target::Player | Target::Guest(_))
            && resident.dim.key() != dimension
        {
            return Err(EntityReadError::Unavailable);
        }
        Ok((resident.target, Some(resident)))
    }

    /// Resolve the handle and return its resident location, if admitted to the level.
    fn native_entity_target_with_location(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        entity: EntityRef,
    ) -> Option<(Target, Option<ServerResident>)> {
        self.resolve_server_entity_in(lp, entity, lp.common.lv.dim().key())
            .ok()
    }

    /// Resolve an entity handle for a visitor query on either side.
    fn native_entity_visit_target(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        entity: EntityRef,
    ) -> Result<Target, EntityReadError> {
        if self.is_logical_server() {
            self.native_server_entity_target(lp, entity)
        } else {
            self.side_native_client_entity_body_target(lp, entity)
        }
    }

    /// Whether a world position sits in an accessible entity section.
    fn entity_position_accessible(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        pos: [f64; 3],
    ) -> bool {
        sunrise_sim::lan::entity::entity_section_accessible(&lp.common.lv.world.chunks, pos)
    }

    /// Whether `target` is discoverable through `LevelEntityGetter`.
    fn entity_target_accessible(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        target: Target,
    ) -> bool {
        match target {
            Target::Player | Target::Guest(_) => true,
            Target::DragonPart(_) => lp
                .common
                .lv
                .bodies
                .dragons
                .iter()
                .next()
                .and_then(|(key, _)| self.side_entity_base(lp, key))
                .is_some_and(|base| {
                    self.entity_position_accessible(lp, base.position().components())
                }),
            _ => self
                .side_server_target_position(lp, target)
                .is_some_and(|pos| self.entity_position_accessible(lp, pos)),
        }
    }

    fn level_ray_trace_nearest_entity(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        level: LevelRef,
        from: [f64; 3],
        to: [f64; 3],
        margin: f64,
        exclude: Option<EntityRef>,
        accept: &mut dyn FnMut(EntityRef) -> bool,
    ) -> Result<Option<EntityRayHit>, LevelReadError> {
        let mut nearest = None;
        self.visit_entity_ray_hits(
            lp,
            level,
            from,
            to,
            margin,
            exclude,
            accept,
            |hit, distance_squared| {
                if nearest.is_none_or(|(_, best)| distance_squared < best) {
                    nearest = Some((hit, distance_squared));
                }
            },
        )?;
        Ok(nearest.map(|(hit, _)| hit))
    }

    fn visit_entity_ray_hits(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        level: LevelRef,
        from: [f64; 3],
        to: [f64; 3],
        margin: f64,
        exclude: Option<EntityRef>,
        mut accept: impl FnMut(EntityRef) -> bool,
        mut visit: impl FnMut(EntityRayHit, f64),
    ) -> Result<(), LevelReadError> {
        if !(margin.is_finite() && from.iter().chain(&to).all(|v| v.is_finite())) {
            return Err(LevelReadError::Unavailable);
        }
        // Every box the inflated or deflated test can hit meets the segment's own box
        // padded by `margin.abs()` (including over-deflated boxes swapped by `Aabb::new`).
        let pad = margin.abs();
        let min = std::array::from_fn(|i| from[i].min(to[i]) - pad);
        let max = std::array::from_fn(|i| from[i].max(to[i]) + pad);
        let start = Vec3::new(from[0], from[1], from[2]);
        let end = Vec3::new(to[0], to[1], to[2]);
        let padding = Vec3::new(margin, margin, margin);
        let _ = self.level_visit_entities_in(lp, level, min, max, &mut |entity| {
            // Match `ProjectileUtil.getEntityHitResult`: filter candidates before reading and
            // clipping their bounding boxes. The walk releases any residency borrow before
            // calling mod code.
            if Some(entity) != exclude
                && accept(entity)
                && let Some(bounds) = self.entity_bounding_box(lp, entity)
                && let Some((hit, distance_squared)) =
                    clip_entity_ray(start, end, padding, entity, bounds)
            {
                visit(hit, distance_squared);
            }
            ControlFlow::Continue(())
        })?;
        Ok(())
    }

    /// `ItemStack.getDestroySpeed` of `tool` on the block at `pos`.
    fn level_block_break_speed(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        level: LevelRef,
        pos: [i32; 3],
        tool: Option<&ItemStack>,
    ) -> Option<f32> {
        let world = self.native_level_read_world(lp, level)?;
        if !world.loaded(pos[0], pos[2]) || !world.shape.contains_y(pos[1]) {
            return None;
        }
        let state = world.block(pos[0], pos[1], pos[2]);
        let name = &self.res.facts().get(state).name;
        Some(self.items().mining_speed(tool, name))
    }

    /// The local face support in an open server level or the current client level,
    /// including shapes published by local block entities. None for unavailable
    /// levels, unloaded or out-of-height blocks, or a shape query error.
    fn level_block_face_sturdy(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        level: LevelRef,
        pos: [i32; 3],
        face: BlockFace,
        support: mod_api::SupportType,
    ) -> Option<bool> {
        crate::game::native_world_read_common::block_face_sturdy(
            self.native_level_read_world(lp, level)?,
            self.res.behaviours(),
            self.res.collision(),
            pos,
            face,
            support,
        )
    }

    /// The entity's yaw and pitch in degrees (`Entity.getYRot`, `getXRot`); 0
    /// for the kinds that don't turn. API 373.
    fn entity_rotation(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        entity: EntityRef,
    ) -> Option<[f32; 2]> {
        Some(self.target_rotation(lp, self.native_entity_read_target(lp, entity)?))
    }

    /// A mob of this game that is resident in a loaded level other than the
    /// one in place, as a kill credit can name one (`getEntityInAnyDimension`):
    /// its identity reads (`entity_kind`, `entity_uuid`, `entity_level`)
    /// answer from there. None on a client or for anything else.
    fn mob_in_other_level<'__loan>(
        &'__loan self,
        lp: &crate::game::Turn<Self::TurnSide>,
        id: u32,
    ) -> Option<(super::Dim, &'__loan super::Mob)>
    where
        '__sg: '__loan,
    {
        if !self.is_logical_server() {
            return None;
        }
        let resident =
            <Self::State as crate::game::side_ops::world::SideOps>::side_server_resident_entity(
                lp, self, id,
            )?;
        if !matches!(resident.target, Target::Mob(_)) {
            return None;
        }
        let key = resident.occupant.entity_key()?;
        <Self::State as crate::game::side_ops::world::SideOps>::side_parked_mob(
            self,
            resident.level,
            key,
        )
    }
}
impl<'__sg, G: crate::game::SideGame<'__sg>> NativeEntityRefsCommonGameExt5<'__sg> for G {}

pub trait NativeEntityRefsCommonGameExt6<'__sg>: crate::game::SideGame<'__sg> {
    /// The entity as a vanilla Mob: a mob or the ender dragon. Players, armor
    /// stands, stale handles and clients are rejected. Mobs taken out for
    /// ticking are unavailable (a #29 follow-up).
    fn mob(&self, lp: &crate::game::Turn<Self::TurnSide>, entity: EntityRef) -> Option<MobRef> {
        match self.native_entity_target(lp, entity)? {
            Target::Mob(_) | Target::Dragon(_) => Some(MobRef::new(entity)),
            _ => None,
        }
    }

    /// The existing portal decision for an available mob in the current level.
    fn mob_can_use_portal(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        mob: MobRef,
    ) -> Option<bool> {
        let Target::Mob(_) = self.native_entity_target(lp, mob.entity())? else {
            return None;
        };
        let key = self.side_entity_key(lp, mob.entity())?;
        let body = lp.common.lv.bodies.mobs.get(key)?;
        let base = self.side_entity_base(lp, key)?;
        let synced = self.side_mob_synced(lp, key)?;
        Some(self.mob_portal_eligible(
            lp,
            sunrise_sim::mobs::MobRead {
                mob: body,
                base,
                synced,
            },
        ))
    }
}
impl<'__sg, G: crate::game::SideGame<'__sg>> NativeEntityRefsCommonGameExt6<'__sg> for G {}

pub trait NativeEntityRefsCommonGameExt7<'__sg>: crate::game::SideGame<'__sg> {
    /// The entity's name as plain text (`Entity.getName`): its custom name,
    /// a player's name, else its type's name. On a client (API
    /// @API:client_entity_refs@), from the custom name the server synced
    /// (`Entity.DATA_CUSTOM_NAME`) and a player's profile name. API
    /// 386.
    fn entity_name(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        entity: EntityRef,
    ) -> Option<String> {
        if let Some(slot) = self.side_native_client_general_type_slot(entity) {
            let name = match self.side_client_entity_custom_name(entity).flatten() {
                Some(name) => sunrise_game_data::scoreboard::remove_click_events(&name).plain(),
                None => {
                    let kind = crate::game::general::general_type_catalog().key(slot);
                    sunrise_game_data::text::Text::translate(
                        &format!("entity.{}", kind.replace(':', ".")),
                        &[],
                    )
                    .plain()
                }
            };
            return Some(name);
        }
        let t = self.native_entity_read_target(lp, entity)?;
        if let Some(result) = self.side_level_player_name(entity) {
            if let Some(name) = result.ok()? {
                return Some(name.to_owned());
            }
            if let Target::Stand(_) = t
                && let Some(name) = self
                    .side_entity_key(lp, entity)
                    .and_then(|key| lp.common.lv.bodies.armor_stands.get(key))
                    .and_then(|a| a.custom_name.as_ref())
            {
                return Some(name.plain());
            }
        }
        Some(self.target_name(lp, t).plain())
    }

    /// `Entity.getCustomName`: the name `setCustomName` gave the entity, as stored (no click
    /// events removed), or None.
    fn entity_custom_name(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        entity: EntityRef,
    ) -> Option<sunrise_game_data::text::Text> {
        let decode = sunrise_sim::entity_nbt::decode_custom_name_text;
        if let Some(name) = self.side_client_entity_custom_name(entity) {
            return name;
        }
        match self.native_entity_read_target(lp, entity)? {
            Target::Player | Target::Guest(_) => None,
            Target::Mob(_) => {
                let key = self.side_entity_key(lp, entity)?;
                lp.common.lv.bodies.mobs.get(key)?;
                self.side_mob_synced(lp, key)?
                    .custom_name()
                    .and_then(decode)
            }
            Target::General(_) => lp
                .common
                .lv
                .bodies
                .general
                .get(self.side_entity_key(lp, entity)?)?
                .custom_name
                .clone(),
            Target::Stand(_) => lp
                .common
                .lv
                .bodies
                .armor_stands
                .get(self.side_entity_key(lp, entity)?)?
                .custom_name
                .clone(),
            Target::Frame(_) => decode(
                lp.common
                    .lv
                    .bodies
                    .item_frames
                    .get(self.side_entity_key(lp, entity)?)?
                    .custom_name
                    .as_ref()?,
            ),
            Target::Bolt(_) => {
                let key = self.side_entity_key(lp, entity)?;
                lp.common.lv.bodies.bolts.get(key)?;
                decode(self.side_entity_cold(lp, key)?.custom_name()?)
            }
            Target::Eye(_) => {
                let key = self.side_entity_key(lp, entity)?;
                lp.common.lv.bodies.eyes.get(key)?;
                decode(self.side_entity_cold(lp, key)?.custom_name()?)
            }
            Target::Cushion(_) => decode(
                lp.common
                    .lv
                    .bodies
                    .cushions
                    .get(self.side_entity_key(lp, entity)?)?
                    .custom_name
                    .as_ref()?,
            ),
            Target::Falling(id) => self
                .side_entity_key(lp, entity)
                .and_then(|key| lp.common.lv.bodies.falling.get(key))
                .and_then(|f| f.saved.as_ref())
                .and_then(|saved| saved.1.get("CustomName"))
                .or_else(|| self.persist_raw(&lp.common, id)?.get("CustomName"))
                .and_then(decode),
            t => decode(
                self.persist_raw(&lp.common, crate::game::commands_common::target_id(t)?)?
                    .get("CustomName")?,
            ),
        }
    }
}
impl<'__sg, G: crate::game::SideGame<'__sg>> NativeEntityRefsCommonGameExt7<'__sg> for G {}

use crate::game::side_ops::mobs_rest::MobsRestSideGameExt as _;

use crate::game::side_ops::modapi_modding::ModapiModdingSideGameExt as _;

use crate::game::side_ops::player::PlayerSideGameExt as _;

use crate::game::tables::{GameItems as _, WorldTablesExt as _};

use crate::game::block_props::BlockPropsGameExt2 as _;

use crate::game::bookshelves_common::BookshelvesCommonGameExt1 as _;

use crate::game::commands_common::CommandsCommonGameExt2 as _;

use crate::game::native_level_refs_common::NativeLevelRefsCommonGameExt1 as _;

use crate::game::pick_entity_common::PickEntityCommonGameExt1 as _;

#[cfg(test)]
mod store_resolution_tests {
    use super::*;
    use mod_api::__private::entity_types as vt;

    /// Entity-type registries are set once per process, so the body runs in a fresh child process.
    #[test]
    #[ignore = "daily"]
    fn mod_entity_types_resolve_their_id_and_family() {
        crate::game::in_own_process(
            "game::native_entity_refs_common::store_resolution_tests::mod_entity_types_resolve_their_id_and_family",
            || {
                mod_platform::__private::test_platform::install();
                let declared = ["ruby:bolt", "ruby:dart", "ruby:hound", "ruby:orphan"];
                mod_api::__private::resolve_entity_types(
                    vt::VANILLA_NAMES.iter().copied().chain(declared),
                    |_| None,
                )
                .unwrap();
                assert!(sunrise_sim::lan::track::register_templates([
                    ("ruby:bolt".into(), "minecraft:snowball".into()),
                    ("ruby:dart".into(), "minecraft:arrow".into()),
                    ("ruby:hound".into(), "minecraft:wolf".into()),
                ]));
                assert!(sunrise_sim::projectiles::register_thrown_types([(
                    "ruby:bolt".into(),
                    "minecraft:snowball".into(),
                    2.0,
                )]));
                sunrise_sim::projectiles::bind_thrown_type_keys(
                    mod_api::__private::resolved_entity_type_key,
                )
                .unwrap();
                assert!(sunrise_sim::projectiles::register_arrow_types([(
                    "ruby:dart".into(),
                    "ruby:shaft".into(),
                    3.5,
                )]));
                sunrise_sim::projectiles::bind_arrow_type_keys(
                    mod_api::__private::resolved_entity_type_key,
                )
                .unwrap();
                let key = |id| mod_api::__private::resolved_entity_type_key(id).unwrap();
                for id in declared {
                    assert!(
                        kind_spec(key(id)).is_none(),
                        "{id} is past the vanilla table"
                    );
                }

                assert_eq!(store_kind_id(vt::PIG), Some("minecraft:pig"));
                assert_eq!(store_family(vt::PIG), Some(Family::Mob));

                let hound = key("ruby:hound");
                assert_eq!(store_kind_id(hound), Some("ruby:hound"));
                assert_eq!(store_family(hound), Some(Family::Mob));

                let bolt = key("ruby:bolt");
                assert_eq!(store_kind_id(bolt), Some("ruby:bolt"));
                assert_eq!(store_family(bolt), Some(Family::Projectile));

                let dart = key("ruby:dart");
                assert_eq!(store_kind_id(dart), Some("ruby:dart"));
                assert_eq!(store_family(dart), Some(Family::Projectile));

                // Registered but neither a template-declared mob nor a thrown or arrow type: no family to store it under.
                let orphan = key("ruby:orphan");
                assert_eq!(store_kind_id(orphan), Some("ruby:orphan"));
                assert_eq!(store_family(orphan), None);

                // A slot past every registry names nothing.
                let unregistered =
                    mod_api::__private::parts_installation::entity_type_key(u32::MAX);
                assert_eq!(store_kind_id(unregistered), None);
                assert_eq!(store_family(unregistered), None);
            },
        );
    }
}
