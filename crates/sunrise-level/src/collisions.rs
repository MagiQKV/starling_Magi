//! Collision queries against the same resident chunks used by the renderer.
//! The development scene has no entities, block entities or world border.
//! Entity-dependent rules use the defaults for players and the supported mobs.
// The defining module of the collide entries: they delegate to each other and
// the border tests exercise them directly; the `clippy.toml` ban (#2414)
// targets their callers elsewhere, not this file.
#![allow(clippy::disallowed_methods)]
use crate::{Result, chunk_cursor::ChunkCursor, world::World};
use std::{io, path::Path, sync::Arc};
use sunrise_core::{
    geometry::{Aabb, Vec3, VoxelShape, border::BorderGeometry},
    position::{BlockPos, ChunkPos},
};
use sunrise_world::{
    block_collision::{BlockCollisionRegistry, DynamicCollisionWorld, ShulkerCollisionState},
    block_collision_scan::{BlockCollisionWorld, CollisionBlock, CollisionScanError},
    collision::CachedCollisionRegistry,
    collision_context::{CollisionContext, CollisionEntity, CollisionItem},
    dynamic_support::DynamicSupportWorld,
    entity_obstruction::EntityIdentity,
    fluid::{FluidKind, FluidState},
    ground_support::{GroundState, find_supporting_block},
    liquid_collision::LiquidCollisionWorld,
    piston_shape::PistonCollisionWorld,
    powder_snow_collision::{PowderSnowEntity, PowderSnowWorld},
    registry::{BlockRegistry, BlockStateId, BlockTableFile},
    world_movement::{
        CollisionCheckRequest, EntityMovementWorld, MovementRequest, no_world_collision,
        resolve_world_movement,
    },
};

pub fn load<'r>(root: &Path, registry: &'r BlockRegistry) -> Result<BlockCollisionRegistry<'r>> {
    let file = BlockTableFile::open(&root.join("cached-collision.nbt"), registry)?;
    let cached = CachedCollisionRegistry::from_table(file.table("collision")?)?;
    if !cached.has_canonical_identities() {
        return Err("scene collisions require canonical shape identities".into());
    }
    Ok(BlockCollisionRegistry::new(Arc::new(cached))?)
}

/// The outline a mod block entity published for its block at `p`, which replaces the declared
/// one for every entity: one lookup, and only for a state that may publish.
pub fn published_outline<'w>(
    world: &'w World,
    binding: &BlockCollisionRegistry<'_>,
    state: BlockStateId,
    p: [i32; 3],
) -> Option<&'w VoxelShape> {
    if !binding.publishes_shapes(state) {
        return None;
    }
    published_shapes(world, binding.registry(), state, p).map(|shapes| shapes.outline())
}

/// The publication at `p` only belongs to the supplied block if its identity matches
/// the block there. Properties can change without replacing that block entity.
pub fn published_shapes<'w>(
    world: &'w World,
    registry: &BlockRegistry,
    state: BlockStateId,
    [x, y, z]: [i32; 3],
) -> Option<&'w crate::chunk::block_entity::published_shapes::PublishedShapes> {
    published_shapes_read(world, registry, state, [x, y, z], || world.block(x, y, z))
}

/// [`published_shapes`] with the caller's read of the block resident at `p`.
fn published_shapes_read<'w>(
    world: &'w World,
    registry: &BlockRegistry,
    state: BlockStateId,
    [x, y, z]: [i32; 3],
    resident: impl FnOnce() -> BlockStateId,
) -> Option<&'w crate::chunk::block_entity::published_shapes::PublishedShapes> {
    let crate::chunk::block_entity::BlockEntity::Mod(entity) =
        world.block_entities.get(&(x, y, z))?
    else {
        return None;
    };
    let shapes = entity.shapes()?;
    let resident = resident();
    (state == resident || registry.state(state)?.name == registry.state(resident)?.name)
        .then_some(shapes)
}

/// What powder snow's and liquids' contextual collisions ask of the colliding
/// entity (`PowderSnowBlock` and `LiquidBlock.getCollisionShape`).
#[derive(Clone, Copy, Debug, Default)]
pub struct PowderSnowSubject<'a> {
    pub main_hand: Option<CollisionItem<'a>>,
    pub fall_distance: f64,
    /// `FallingBlockEntity`.
    pub falling_block: bool,
    /// A living entity with leather boots on its feet.
    pub leather_boots: bool,
    /// `EntityTypeTags.POWDER_SNOW_WALKABLE_MOBS`.
    pub walkable_type: bool,
    /// A strider: lava sources hold it up (`canStandOnFluid`), on its
    /// `getLiquidCollisionShape`.
    pub lava_walker: bool,
}
/// `Strider.getLiquidCollisionShape`: `Block.column(16.0, 0.0, 8.0)`.
fn strider_liquid_shape() -> VoxelShape {
    VoxelShape::from_cube([1, 2, 1], &[true, false]).expect("a valid half-block column")
}

// Vanilla scopes this direction to Entity.move while a piston pushes it.
thread_local! {
    static PISTON_NOCLIP: std::cell::Cell<Option<sunrise_core::geometry::Direction>> = const { std::cell::Cell::new(None) };
}

/// Suppress the moving part of pistons moving in this direction during a push.
pub fn with_piston_noclip<T>(
    direction: sunrise_core::geometry::Direction,
    f: impl FnOnce() -> T,
) -> T {
    struct Reset(Option<sunrise_core::geometry::Direction>);
    impl Drop for Reset {
        fn drop(&mut self) {
            PISTON_NOCLIP.with(|value| value.set(self.0));
        }
    }
    let previous = PISTON_NOCLIP.with(|value| value.replace(Some(direction)));
    let _reset = Reset(previous);
    f()
}

pub struct SceneCollisions<'w, 'r> {
    pub world: &'w World,
    pub binding: &'w BlockCollisionRegistry<'r>,
    /// The entity colliding, for powder snow; None: no fall, no boots.
    pub subject: Option<PowderSnowSubject<'w>>,
}
/// Already selected entity boxes alongside the resident block collision world.
pub struct EntityCollisions<'a, W> {
    pub blocks: W,
    pub entities: &'a [Aabb],
    /// The world border and the moving entity's x and z
    /// (`CollisionGetter.borderCollision`); None: the blocks' answer.
    pub border: Option<(&'a BorderGeometry, [f64; 2])>,
}
impl<W: BlockCollisionWorld> BlockCollisionWorld for EntityCollisions<'_, W> {
    type Error = W::Error;
    type Chunk = W::Chunk;
    fn collision_chunk(
        &mut self,
        p: ChunkPos,
    ) -> std::result::Result<Option<Self::Chunk>, Self::Error> {
        self.blocks.collision_chunk(p)
    }
    fn collision_block(
        &mut self,
        chunk: Self::Chunk,
        p: BlockPos,
    ) -> std::result::Result<CollisionBlock, Self::Error> {
        self.blocks.collision_block(chunk, p)
    }
    fn is_suffocating(
        &mut self,
        chunk: Self::Chunk,
        block: CollisionBlock,
        p: BlockPos,
    ) -> std::result::Result<bool, Self::Error> {
        self.blocks.is_suffocating(chunk, block, p)
    }
    fn may_reach_out(
        &mut self,
        chunk: Self::Chunk,
        section_y: i32,
    ) -> std::result::Result<bool, Self::Error> {
        self.blocks.may_reach_out(chunk, section_y)
    }
    fn section_is_empty(
        &mut self,
        chunk: Self::Chunk,
        section_y: i32,
    ) -> std::result::Result<bool, Self::Error> {
        self.blocks.section_is_empty(chunk, section_y)
    }
    fn missing_chunks_stay_missing(&self) -> bool {
        self.blocks.missing_chunks_stay_missing()
    }
    fn context_shape(
        &mut self,
        block: CollisionBlock,
        p: BlockPos,
        context: &CollisionContext<'_>,
    ) -> std::result::Result<VoxelShape, Self::Error> {
        self.blocks.context_shape(block, p, context)
    }
}
impl<W: EntityMovementWorld<Error = io::Error>> EntityMovementWorld for EntityCollisions<'_, W> {
    type Error = io::Error;
    fn entity_collisions(
        &mut self,
        entity: EntityIdentity,
        bounds: Aabb,
    ) -> io::Result<Vec<VoxelShape>> {
        let mut shapes = self.blocks.entity_collisions(entity, bounds)?;
        for &aabb in self.entities {
            // EntityGetter.getEntityCollisions expands its entity query by 1e-7.
            if aabb.intersects(bounds.inflate(Vec3::new(1.0e-7, 1.0e-7, 1.0e-7))) {
                shapes.push(VoxelShape::from_box(aabb).map_err(io::Error::other)?);
            }
        }
        Ok(shapes)
    }
    /// `WorldBorder.isInsideCloseToBorder`: an entity inside the border and
    /// near it collides with its walls.
    fn movement_border(
        &mut self,
        entity: EntityIdentity,
        bounds: Aabb,
    ) -> io::Result<Option<VoxelShape>> {
        let Some((border, [x, z])) = self.border else {
            return self.blocks.movement_border(entity, bounds);
        };
        if !border.is_inside_close_to_border(x, z, bounds) {
            return Ok(None);
        }
        border.collision_shape().map(Some).map_err(io::Error::other)
    }
    fn moving_colliders(
        &mut self,
        entity: EntityIdentity,
        bounds: Aabb,
        out: &mut Vec<sunrise_core::geometry::oriented::OrientedCollider>,
    ) -> io::Result<()> {
        self.blocks.moving_colliders(entity, bounds, out)
    }
    fn has_entity_collision(&mut self, entity: EntityIdentity, bounds: Aabb) -> io::Result<bool> {
        if self.blocks.has_entity_collision(entity, bounds)? {
            return Ok(true);
        }
        if self.entities.is_empty() {
            return Ok(false);
        }
        let expanded = bounds.inflate(Vec3::new(1.0e-7, 1.0e-7, 1.0e-7));
        for &aabb in self.entities {
            if aabb.intersects(expanded) {
                if !aabb.min_position().is_finite() || !aabb.max_position().is_finite() {
                    let _ = VoxelShape::from_box(aabb).map_err(io::Error::other)?;
                }
                return Ok(true);
            }
        }
        Ok(false)
    }
    fn has_moving_collider(&mut self, entity: EntityIdentity, bounds: Aabb) -> io::Result<bool> {
        self.blocks.has_moving_collider(entity, bounds)
    }
}
impl<'a, W> EntityCollisions<'a, W>
where
    W: BlockCollisionWorld<Error = io::Error> + EntityMovementWorld<Error = io::Error>,
{
    /// `EntityCollisions` for a body the world border also stops: the border
    /// and the body's own x and z (`WorldBorder.isInsideCloseToBorder`).
    pub fn with_border(blocks: W, border: &'a BorderGeometry, at: [f64; 2]) -> Self {
        Self {
            blocks,
            entities: &[],
            border: Some((border, at)),
        }
    }
    /// `SceneCollisions::resolve` that also stops at the entity boxes and,
    /// with a border, at the world border's walls.
    pub fn resolve(
        &mut self,
        bounds: Aabb,
        movement: Vec3,
        max_step: f32,
        on_ground: bool,
    ) -> Result<Vec3> {
        let context = CollisionContext::position(bounds.min_position().y);
        self.resolve_with_context(bounds, movement, max_step, on_ground, context)
    }
    /// [`Self::resolve`] with the entity's captured collision context.
    pub fn resolve_with_context(
        &mut self,
        bounds: Aabb,
        movement: Vec3,
        max_step: f32,
        on_ground: bool,
        context: CollisionContext<'_>,
    ) -> Result<Vec3> {
        Ok(resolve_world_movement(
            self,
            MovementRequest {
                entity: context.entity().unwrap_or(EntityIdentity(0)),
                context,
                bounds,
                movement,
                max_step,
                on_ground,
                candidate_budget: 1_000_000,
            },
        )?)
    }
}
impl<'w, 'r> SceneCollisions<'w, 'r> {
    /// This scene as a [`CursorSceneCollisions`] without a cursor, which answers for both.
    #[inline]
    fn cursor_scene(&self) -> CursorSceneCollisions<'w, 'w, 'r> {
        CursorSceneCollisions::direct(self.world, self.binding, self.subject)
    }

    /// [`CursorSceneCollisions::update_ground_support`].
    pub fn update_ground_support(
        &mut self,
        ground: &mut GroundState,
        feet: Vec3,
        bounds: Aabb,
        movement: Option<Vec3>,
        context: CollisionContext<'_>,
    ) -> std::result::Result<(), CollisionScanError<io::Error>> {
        self.cursor_scene()
            .update_ground_support(ground, feet, bounds, movement, context)
    }

    /// [`CursorSceneCollisions::resolve`].
    pub fn resolve(
        &mut self,
        bounds: Aabb,
        movement: Vec3,
        max_step: f32,
        on_ground: bool,
    ) -> Result<Vec3> {
        self.cursor_scene()
            .resolve(bounds, movement, max_step, on_ground)
    }

    /// [`CursorSceneCollisions::resolve_in_border`].
    pub fn resolve_in_border(
        self,
        bounds: Aabb,
        movement: Vec3,
        max_step: f32,
        on_ground: bool,
        border: Option<(&BorderGeometry, [f64; 2])>,
    ) -> Result<Vec3> {
        self.cursor_scene()
            .resolve_in_border(bounds, movement, max_step, on_ground, border)
    }

    /// [`CursorSceneCollisions::resolve_in_border_with`].
    pub fn resolve_in_border_with(
        self,
        bounds: Aabb,
        movement: Vec3,
        max_step: f32,
        on_ground: bool,
        border: Option<(&BorderGeometry, [f64; 2])>,
        entities: &[Aabb],
    ) -> Result<Vec3> {
        self.cursor_scene()
            .resolve_in_border_with(bounds, movement, max_step, on_ground, border, entities)
    }

    /// [`CursorSceneCollisions::resolve_with_context`].
    pub fn resolve_with_context(
        &mut self,
        bounds: Aabb,
        movement: Vec3,
        max_step: f32,
        on_ground: bool,
        context: CollisionContext<'_>,
    ) -> Result<Vec3> {
        self.cursor_scene()
            .resolve_with_context(bounds, movement, max_step, on_ground, context)
    }

    /// [`CursorSceneCollisions::unobstructed`].
    pub fn unobstructed(&mut self, bounds: Aabb) -> Result<bool> {
        self.cursor_scene().unobstructed(bounds)
    }

    /// [`CursorSceneCollisions::cells_without_collision`].
    pub fn cells_without_collision(&self, bounds: Aabb) -> bool {
        self.cursor_scene().cells_without_collision(bounds)
    }
}

/// Where a [`CursorSceneCollisions`] reads columns: the world, or a cursor naming its world.
#[derive(Clone, Copy)]
enum WorldSource<'c, 'w> {
    Direct(&'w World),
    Cursor(&'c ChunkCursor<'w>),
}

impl<'w> WorldSource<'_, 'w> {
    #[inline]
    fn world(self) -> &'w World {
        match self {
            Self::Direct(world) => world,
            Self::Cursor(cursor) => cursor.world(),
        }
    }
}

/// [`SceneCollisions`] reading columns and blocks through a [`ChunkCursor`] of the same world when given.
pub struct CursorSceneCollisions<'c, 'w, 'r> {
    source: WorldSource<'c, 'w>,
    pub binding: &'c BlockCollisionRegistry<'r>,
    /// The entity colliding, for powder snow; None: no fall, no boots.
    pub subject: Option<PowderSnowSubject<'c>>,
}

impl<'c, 'w, 'r> CursorSceneCollisions<'c, 'w, 'r> {
    /// A scene over the cursor's world, reading its columns through the cursor.
    pub fn new(
        cursor: &'c ChunkCursor<'w>,
        binding: &'c BlockCollisionRegistry<'r>,
        subject: Option<PowderSnowSubject<'c>>,
    ) -> Self {
        Self {
            source: WorldSource::Cursor(cursor),
            binding,
            subject,
        }
    }

    /// A scene over `world`, reading its columns from the world itself.
    pub fn direct(
        world: &'w World,
        binding: &'c BlockCollisionRegistry<'r>,
        subject: Option<PowderSnowSubject<'c>>,
    ) -> Self {
        Self {
            source: WorldSource::Direct(world),
            binding,
            subject,
        }
    }

    /// A scene over `world`, through `cursor` when given; panics on a cursor of another world.
    pub fn with_optional_cursor(
        world: &'w World,
        cursor: Option<&'c ChunkCursor<'w>>,
        binding: &'c BlockCollisionRegistry<'r>,
        subject: Option<PowderSnowSubject<'c>>,
    ) -> Self {
        match cursor {
            Some(cursor) => {
                assert!(
                    std::ptr::eq(cursor.world(), world),
                    "ChunkCursor bound to a different World"
                );
                Self::new(cursor, binding, subject)
            }
            None => Self::direct(world, binding, subject),
        }
    }

    /// The world the scene reads.
    #[inline]
    fn world(&self) -> &'w World {
        self.source.world()
    }

    /// The resident column at chunk `(cx, cz)`.
    #[inline]
    fn chunk(&self, cx: i32, cz: i32) -> Option<&'c crate::chunk::Chunk> {
        match self.source {
            WorldSource::Cursor(cursor) => cursor.chunk(cx, cz),
            WorldSource::Direct(world) => world.chunk_at(cx, cz),
        }
    }

    /// The block at `(x, y, z)`, air where no column is resident.
    #[inline]
    fn block(&self, x: i32, y: i32, z: i32) -> BlockStateId {
        match self.source {
            WorldSource::Cursor(cursor) => cursor.block(x, y, z),
            WorldSource::Direct(world) => world.block(x, y, z),
        }
    }
}

impl<'c> CursorSceneCollisions<'c, '_, '_> {
    /// `Entity.checkSupportingBlock` against this entity's contextual shapes.
    pub fn update_ground_support(
        &mut self,
        ground: &mut GroundState,
        feet: Vec3,
        bounds: Aabb,
        movement: Option<Vec3>,
        context: CollisionContext<'_>,
    ) -> std::result::Result<(), CollisionScanError<io::Error>> {
        ground.check_support(ground.on_ground, bounds, movement, |bounds| {
            find_supporting_block(
                self,
                context.at_entity_height(feet.y),
                feet,
                bounds,
                usize::MAX,
            )
        })
    }

    /// Position contexts permit geometric movement probes without inventing a
    /// player, inventory, effects or fluid-standing behavior. A supplied subject
    /// collides as a living entity with its captured main-hand stack.
    pub fn resolve(
        &mut self,
        bounds: Aabb,
        movement: Vec3,
        max_step: f32,
        on_ground: bool,
    ) -> Result<Vec3> {
        self.resolve_with_context(bounds, movement, max_step, on_ground, self.context(bounds))
    }
    /// [`Self::resolve`], also stopped by the world border's walls when one is
    /// given with the moving entity's x and z: `Entity.collectColliders` adds
    /// `WorldBorder.getCollisionShape` for any entity inside and close to it.
    pub fn resolve_in_border(
        self,
        bounds: Aabb,
        movement: Vec3,
        max_step: f32,
        on_ground: bool,
        border: Option<(&BorderGeometry, [f64; 2])>,
    ) -> Result<Vec3> {
        self.resolve_in_border_with(bounds, movement, max_step, on_ground, border, &[])
    }
    /// [`Self::resolve_in_border`], also stopped by `entities`: the boxes
    /// `EntityGetter.getEntityCollisions` gave the moving entity.
    pub fn resolve_in_border_with(
        self,
        bounds: Aabb,
        movement: Vec3,
        max_step: f32,
        on_ground: bool,
        border: Option<(&BorderGeometry, [f64; 2])>,
        entities: &[Aabb],
    ) -> Result<Vec3> {
        let context = self.context(bounds);
        EntityCollisions {
            blocks: self,
            entities,
            border,
        }
        .resolve_with_context(bounds, movement, max_step, on_ground, context)
    }
    /// Resolve movement with the entity's captured collision context. Most
    /// callers only need the position context; entities such as falling blocks
    /// also affect contextual block shapes (for example powder snow).
    pub fn resolve_with_context(
        &mut self,
        bounds: Aabb,
        movement: Vec3,
        max_step: f32,
        on_ground: bool,
        context: CollisionContext<'_>,
    ) -> Result<Vec3> {
        Ok(resolve_world_movement(
            self,
            MovementRequest {
                entity: context.entity().unwrap_or(EntityIdentity(0)),
                context,
                bounds,
                movement,
                max_step,
                on_ground,
                candidate_budget: 1_000_000,
            },
        )?)
    }
    /// The collision context [`Self::resolve`] gives a box: its subject's, or the position's.
    pub fn context(&self, bounds: Aabb) -> CollisionContext<'c> {
        let y = bounds.min_position().y;
        let Some(subject) = self.subject else {
            return CollisionContext::position(y);
        };
        CollisionContext::for_entity(
            CollisionEntity {
                identity: EntityIdentity(0),
                kind: sunrise_world::collision_context::EntityContextKind::Living,
                y,
                descending: false,
                main_hand: Some(subject.main_hand.unwrap_or(CollisionItem::EMPTY)),
            },
            false,
        )
    }
    pub fn unobstructed(&mut self, bounds: Aabb) -> Result<bool> {
        Ok(no_world_collision(
            self,
            CollisionCheckRequest {
                entity: EntityIdentity(0),
                context: CollisionContext::position(bounds.min_position().y),
                bounds,
                candidate_budget: 1_000_000,
            },
        )?)
    }
}
/// `noCollision(null, box)`: block collisions under the empty collision
/// context, as entity-less queries such as spawn checks use.
pub fn no_collision_empty<W, E>(world: &mut W, bounds: Aabb) -> bool
where
    W: BlockCollisionWorld<Error = E> + EntityMovementWorld<Error = E>,
{
    no_collision_in(world, bounds, false)
}
/// `noCollision(null, box, true)`: the same with liquids colliding as
/// blocks (`CollisionContext.emptyWithFluidCollisions`).
pub fn no_collision_or_liquid<W, E>(world: &mut W, bounds: Aabb) -> bool
where
    W: BlockCollisionWorld<Error = E> + EntityMovementWorld<Error = E>,
{
    no_collision_in(world, bounds, true)
}
/// `CollisionGetter.noCollision(entity, bounds)`: retain the real entity snapshot.
pub fn no_collision_with_context<W, E>(
    world: &mut W,
    bounds: Aabb,
    context: CollisionContext<'_>,
) -> bool
where
    W: BlockCollisionWorld<Error = E> + EntityMovementWorld<Error = E>,
{
    no_world_collision(
        world,
        CollisionCheckRequest {
            entity: context.entity().unwrap_or(EntityIdentity(0)),
            context,
            bounds,
            candidate_budget: 1_000_000,
        },
    )
    .unwrap_or(false)
}
/// `Level.loadedAndEntityCanStandOn(pos, projectile)` with the projectile's
/// feet at `entity_y` (`loadedAndEntityCanStandOnFace` with `UP`):
/// `Block.isFaceFull(state.getCollisionShape(level, pos,
/// CollisionContext.of(projectile)), UP)`. A projectile is not living and never
/// falls (it moves by `setPos`), so powder snow and liquids hold nothing up
/// and only scaffolding reads the height. An unloaded or out-of-world block
/// reads as air.
pub fn projectile_can_stand_on(
    world: &World,
    binding: &BlockCollisionRegistry<'_>,
    pos: BlockPos,
    entity_y: f64,
) -> bool {
    use sunrise_core::geometry::{Direction, ShapeOp};
    let mut scene = SceneCollisions {
        world,
        binding,
        subject: None,
    };
    let state = world.block(pos.x, pos.y, pos.z);
    let context = CollisionContext::position(entity_y);
    binding
        .collision_shape_with_context(&mut scene, state, pos, &context)
        .is_ok_and(|shape| {
            shape.is_block()
                || shape.face_shape(Direction::Up).is_ok_and(|face| {
                    VoxelShape::block()
                        .join_is_not_empty(&face, ShapeOp::XOR)
                        .is_ok_and(|differs| !differs)
                })
        })
}
fn no_collision_in<W, E>(world: &mut W, bounds: Aabb, fluids: bool) -> bool
where
    W: BlockCollisionWorld<Error = E> + EntityMovementWorld<Error = E>,
{
    no_world_collision(
        world,
        CollisionCheckRequest {
            entity: EntityIdentity(0),
            context: CollisionContext::empty(fluids),
            bounds,
            candidate_budget: 1_000_000,
        },
    )
    .unwrap_or(false)
}
impl CursorSceneCollisions<'_, '_, '_> {
    /// Whether a `BlockCollisionScan` of `bounds` would find no shape, told without
    /// building one: no block that can collide in its inner cells, and no block that
    /// reaches out of its cell in the sections of its outer ones (where unsure, false:
    /// the scan decides). The same cells, blocks and section flags the scan reads.
    pub fn cells_without_collision(&self, bounds: Aabb) -> bool {
        let (min, max) = (bounds.min_position(), bounds.max_position());
        if !min.is_finite() || !max.is_finite() {
            return false;
        }
        // The scan's cells: one past the box on every side (`block_collision_scan::cells`).
        let lo = BlockPos::containing(Vec3::new(min.x - 1.0e-7, min.y - 1.0e-7, min.z - 1.0e-7))
            .offset(-1, -1, -1);
        let hi = BlockPos::containing(Vec3::new(max.x + 1.0e-7, max.y + 1.0e-7, max.z + 1.0e-7))
            .offset(1, 1, 1);
        let size = |a: i32, b: i32| i64::from(b) - i64::from(a) + 1;
        let cells = [size(lo.x, hi.x), size(lo.y, hi.y), size(lo.z, hi.z)]
            .into_iter()
            .try_fold(1i64, |n, size| n.checked_mul(size));
        if lo.x > hi.x || lo.y > hi.y || lo.z > hi.z || cells.is_none_or(|n| n > 4096) {
            return false;
        }
        // A column and section at a time. Most boxes lie in a few sections whose palette says that no
        // block in them can matter (nothing that collides, nothing that reaches out of its cell), and
        // then none of their cells is read: a particle's box at speed spans dozens of cells.
        for cz in (lo.z >> 4)..=(hi.z >> 4) {
            for cx in (lo.x >> 4)..=(hi.x >> 4) {
                // The scan passes the cells of a column that is not resident.
                let Some(chunk) = self.chunk(cx, cz) else {
                    continue;
                };
                let (x0, x1) = (lo.x.max(cx << 4), hi.x.min((cx << 4) + 15));
                let (z0, z1) = (lo.z.max(cz << 4), hi.z.min((cz << 4) + 15));
                for sy in (lo.y >> 4)..=(hi.y >> 4) {
                    let reaches = self.section_reaches_out(chunk, sy);
                    if !reaches && self.section_blocks_all_empty(chunk, sy) {
                        continue;
                    }
                    let (y0, y1) = (lo.y.max(sy << 4), hi.y.min((sy << 4) + 15));
                    if !reaches {
                        // Nothing in the section reaches out of its cell: only the inner cells matter.
                        for z in z0.max(lo.z + 1)..=z1.min(hi.z - 1) {
                            for y in y0.max(lo.y + 1)..=y1.min(hi.y - 1) {
                                for x in x0.max(lo.x + 1)..=x1.min(hi.x - 1) {
                                    if self.binding.may_collide(chunk.block(x, y, z)) {
                                        return false;
                                    }
                                }
                            }
                        }
                        continue;
                    }
                    for z in z0..=z1 {
                        let outer_z = z == lo.z || z == hi.z;
                        for y in y0..=y1 {
                            let outer_y = y == lo.y || y == hi.y;
                            for x in x0..=x1 {
                                let outer = [x == lo.x || x == hi.x, outer_y, outer_z];
                                let kind = outer.into_iter().filter(|&o| o).count();
                                if kind == 3 {
                                    continue;
                                }
                                if kind != 0 {
                                    if reaches {
                                        return false;
                                    }
                                    continue;
                                }
                                if self.binding.may_collide(chunk.block(x, y, z)) {
                                    return false;
                                }
                            }
                        }
                    }
                }
            }
        }
        true
    }

    /// Whether every block a section's palette holds has an empty collision shape (air, plants);
    /// false for a palette of the whole registry or a section outside the column.
    fn section_blocks_all_empty(&self, chunk: &crate::chunk::Chunk, section_y: i32) -> bool {
        let blocks = usize::try_from(section_y - (chunk.min_y() >> 4))
            .ok()
            .and_then(|s| chunk.sections.get(s))
            .map(|section| &section.blocks);
        blocks.is_some_and(|blocks| {
            !blocks.is_global()
                && !blocks.maybe_has(|v| {
                    self.binding
                        .collision_block(BlockStateId(v))
                        .map_or(true, |block| !block.empty_shape)
                })
        })
    }

    /// `may_reach_out`: whether a section's palette holds a block that reaches out of
    /// its cell; a global palette, or a section outside the column, may.
    fn section_reaches_out(&self, chunk: &crate::chunk::Chunk, section_y: i32) -> bool {
        let blocks = usize::try_from(section_y - (chunk.min_y() >> 4))
            .ok()
            .and_then(|s| chunk.sections.get(s))
            .map(|section| &section.blocks);
        blocks.is_none_or(|blocks| {
            blocks.is_global() || blocks.maybe_has(|v| self.binding.reaches_out(BlockStateId(v)))
        })
    }
}
impl<'c> BlockCollisionWorld for CursorSceneCollisions<'c, '_, '_> {
    type Error = io::Error;
    /// The resident column, looked up once per chunk the scan enters.
    type Chunk = &'c crate::chunk::Chunk;
    fn collision_chunk(&mut self, p: ChunkPos) -> io::Result<Option<Self::Chunk>> {
        Ok(self.chunk(p.x, p.z))
    }
    fn collision_block(&mut self, chunk: Self::Chunk, p: BlockPos) -> io::Result<CollisionBlock> {
        self.binding.collision_block(chunk.block(p.x, p.y, p.z))
    }
    /// From the section's palette, without reading its blocks; a palette
    /// of the whole registry reads every cell.
    fn may_reach_out(&mut self, chunk: Self::Chunk, section_y: i32) -> io::Result<bool> {
        Ok(self.section_reaches_out(chunk, section_y))
    }
    /// From the section's palette: every block it can hold has an empty shape (air, plants).
    /// A palette of the whole registry, or a section outside the column, is read cell by cell.
    fn section_is_empty(&mut self, chunk: Self::Chunk, section_y: i32) -> io::Result<bool> {
        Ok(self.section_blocks_all_empty(chunk, section_y))
    }
    /// The resident columns do not change while a scan runs, and looking one up changes nothing.
    fn missing_chunks_stay_missing(&self) -> bool {
        true
    }
    fn is_suffocating(
        &mut self,
        _: Self::Chunk,
        _: CollisionBlock,
        _: BlockPos,
    ) -> io::Result<bool> {
        Ok(false)
    }
    fn context_shape(
        &mut self,
        block: CollisionBlock,
        p: BlockPos,
        context: &CollisionContext<'_>,
    ) -> io::Result<VoxelShape> {
        self.binding
            .collision_shape_with_context(self, block.state, p, context)
            .map_err(io::Error::other)
    }
}
impl EntityMovementWorld for CursorSceneCollisions<'_, '_, '_> {
    type Error = io::Error;
    fn entity_collisions(&mut self, _: EntityIdentity, _: Aabb) -> io::Result<Vec<VoxelShape>> {
        Ok(Vec::new())
    }
    fn movement_border(&mut self, _: EntityIdentity, _: Aabb) -> io::Result<Option<VoxelShape>> {
        Ok(None)
    }
    /// The moving colliders the game placed for this pass: every mover resolves through here.
    fn moving_colliders(
        &mut self,
        entity: EntityIdentity,
        bounds: Aabb,
        out: &mut Vec<sunrise_core::geometry::oriented::OrientedCollider>,
    ) -> io::Result<()> {
        crate::moving_colliders::near(entity, bounds, out);
        Ok(())
    }
    fn has_entity_collision(&mut self, _: EntityIdentity, _: Aabb) -> io::Result<bool> {
        Ok(false)
    }
    fn has_moving_collider(&mut self, entity: EntityIdentity, bounds: Aabb) -> io::Result<bool> {
        Ok(crate::moving_colliders::any_near_intersecting(
            entity, bounds,
        ))
    }
}
impl DynamicSupportWorld for CursorSceneCollisions<'_, '_, '_> {
    type Error = io::Error;
    /// `ShulkerBoxBlockEntity.isClosed`: whether the lid is still shut. A
    /// closed box collides as its plain block (`ShulkerBoxBlock.getShape`
    /// asks the block entity, which has grown once the lid starts to open).
    fn shulker_is_closed(&mut self, p: [i32; 3]) -> io::Result<Option<bool>> {
        Ok(self
            .world()
            .shulkers
            .get(&p)
            .map(|s| s.status == crate::shulker_box::ShulkerStatus::Closed))
    }
    /// `MovingPistonBlock.getCollisionShape`: the block entity's moving shape
    /// (`PistonMovingBlockEntity.getCollisionShape`), outside any push.
    fn moving_piston_shape(&mut self, p: [i32; 3]) -> io::Result<Option<VoxelShape>> {
        let Some(&(_, piston)) = self.world().moving_pistons.iter().find(|(q, _)| *q == p) else {
            return Ok(None);
        };
        let binding = self.binding;
        let Some(pistons) = binding.pistons() else {
            return Ok(None);
        };
        pistons
            .collision_shape(self, p, piston, PISTON_NOCLIP.with(|value| value.get()))
            .map(Some)
            .map_err(io::Error::other)
    }
    /// The shapes a mod block entity published for its block: one lookup of the entity at
    /// the position, whose built shape is shared, not made again.
    fn published_collision_shape(
        &mut self,
        p: [i32; 3],
        state: BlockStateId,
    ) -> io::Result<Option<VoxelShape>> {
        Ok(
            published_shapes_read(self.world(), self.binding.registry(), state, p, || {
                self.block(p[0], p[1], p[2])
            })
            .map(|shapes| shapes.collision().clone()),
        )
    }
}
impl PistonCollisionWorld for CursorSceneCollisions<'_, '_, '_> {
    type Error = io::Error;
    /// `BlockState.getCollisionShape(level, pos)` of the moved state.
    fn collision_shape(&mut self, state: BlockStateId, p: [i32; 3]) -> io::Result<VoxelShape> {
        let binding = self.binding;
        binding
            .collision_shape(self, state, p)
            .map_err(io::Error::other)
    }
}
impl DynamicCollisionWorld for CursorSceneCollisions<'_, '_, '_> {
    /// `ShulkerBoxBlockEntity.getBoundingBox`: the box's collision shape
    /// (`getShape`) is the free shape grown by the lid's progress, which is
    /// what lets an entity sink into an opening box. None: no such box here.
    fn shulker_collision_state(
        &mut self,
        p: [i32; 3],
    ) -> io::Result<Option<ShulkerCollisionState>> {
        Ok(self
            .world()
            .shulkers
            .get(&p)
            .map(|s| ShulkerCollisionState {
                previous_progress: s.progress_old,
                progress: s.progress,
            }))
    }
}
impl LiquidCollisionWorld for CursorSceneCollisions<'_, '_, '_> {
    type Error = io::Error;
    /// Only striders stand on fluids.
    fn entity_liquid_shape(&mut self, _: EntityIdentity) -> io::Result<VoxelShape> {
        Ok(if self.subject.is_some_and(|s| s.lava_walker) {
            strider_liquid_shape()
        } else {
            VoxelShape::empty()
        })
    }
    fn fluid(&mut self, p: BlockPos) -> io::Result<FluidState> {
        FluidState::from_block(
            self.binding
                .registry()
                .state(self.block(p.x, p.y, p.z))
                .ok_or_else(|| io::Error::other("scene fluid state outside registry"))?,
        )
    }
    /// `Strider.canStandOnFluid`: lava.
    fn entity_can_stand(&mut self, _: EntityIdentity, fluid: FluidState) -> io::Result<bool> {
        Ok(self.subject.is_some_and(|s| s.lava_walker)
            && matches!(fluid.kind(), FluidKind::Lava | FluidKind::FlowingLava))
    }
}
impl PowderSnowWorld for CursorSceneCollisions<'_, '_, '_> {
    type Error = io::Error;
    fn powder_snow_entity(&mut self, _: EntityIdentity) -> io::Result<PowderSnowEntity> {
        let subject = self.subject.unwrap_or_default();
        Ok(PowderSnowEntity {
            fall_distance: subject.fall_distance,
            falling_block: subject.falling_block,
        })
    }
    fn powder_snow_walkable_tag(&mut self, _: EntityIdentity) -> io::Result<bool> {
        Ok(self.subject.is_some_and(|s| s.walkable_type))
    }
    fn feet_are_leather_boots(&mut self, _: EntityIdentity) -> io::Result<bool> {
        Ok(self.subject.is_some_and(|s| s.leather_boots))
    }
}

impl<'w> BlockCollisionWorld for SceneCollisions<'w, '_> {
    type Error = io::Error;
    type Chunk = &'w crate::chunk::Chunk;
    fn collision_chunk(&mut self, p: ChunkPos) -> io::Result<Option<Self::Chunk>> {
        self.cursor_scene().collision_chunk(p)
    }
    fn collision_block(&mut self, chunk: Self::Chunk, p: BlockPos) -> io::Result<CollisionBlock> {
        self.cursor_scene().collision_block(chunk, p)
    }
    fn may_reach_out(&mut self, chunk: Self::Chunk, section_y: i32) -> io::Result<bool> {
        self.cursor_scene().may_reach_out(chunk, section_y)
    }
    fn section_is_empty(&mut self, chunk: Self::Chunk, section_y: i32) -> io::Result<bool> {
        self.cursor_scene().section_is_empty(chunk, section_y)
    }
    fn missing_chunks_stay_missing(&self) -> bool {
        self.cursor_scene().missing_chunks_stay_missing()
    }
    fn is_suffocating(
        &mut self,
        chunk: Self::Chunk,
        block: CollisionBlock,
        p: BlockPos,
    ) -> io::Result<bool> {
        self.cursor_scene().is_suffocating(chunk, block, p)
    }
    fn context_shape(
        &mut self,
        block: CollisionBlock,
        p: BlockPos,
        context: &CollisionContext<'_>,
    ) -> io::Result<VoxelShape> {
        self.cursor_scene().context_shape(block, p, context)
    }
}
impl EntityMovementWorld for SceneCollisions<'_, '_> {
    type Error = io::Error;
    fn entity_collisions(
        &mut self,
        entity: EntityIdentity,
        bounds: Aabb,
    ) -> io::Result<Vec<VoxelShape>> {
        self.cursor_scene().entity_collisions(entity, bounds)
    }
    fn movement_border(
        &mut self,
        entity: EntityIdentity,
        bounds: Aabb,
    ) -> io::Result<Option<VoxelShape>> {
        self.cursor_scene().movement_border(entity, bounds)
    }
    fn moving_colliders(
        &mut self,
        entity: EntityIdentity,
        bounds: Aabb,
        out: &mut Vec<sunrise_core::geometry::oriented::OrientedCollider>,
    ) -> io::Result<()> {
        self.cursor_scene().moving_colliders(entity, bounds, out)
    }
    fn has_entity_collision(&mut self, entity: EntityIdentity, bounds: Aabb) -> io::Result<bool> {
        self.cursor_scene().has_entity_collision(entity, bounds)
    }
    fn has_moving_collider(&mut self, entity: EntityIdentity, bounds: Aabb) -> io::Result<bool> {
        self.cursor_scene().has_moving_collider(entity, bounds)
    }
}
impl DynamicSupportWorld for SceneCollisions<'_, '_> {
    type Error = io::Error;
    fn shulker_is_closed(&mut self, p: [i32; 3]) -> io::Result<Option<bool>> {
        self.cursor_scene().shulker_is_closed(p)
    }
    fn moving_piston_shape(&mut self, p: [i32; 3]) -> io::Result<Option<VoxelShape>> {
        self.cursor_scene().moving_piston_shape(p)
    }
    fn published_collision_shape(
        &mut self,
        p: [i32; 3],
        state: BlockStateId,
    ) -> io::Result<Option<VoxelShape>> {
        self.cursor_scene().published_collision_shape(p, state)
    }
}
impl PistonCollisionWorld for SceneCollisions<'_, '_> {
    type Error = io::Error;
    fn collision_shape(&mut self, state: BlockStateId, p: [i32; 3]) -> io::Result<VoxelShape> {
        PistonCollisionWorld::collision_shape(&mut self.cursor_scene(), state, p)
    }
}
impl DynamicCollisionWorld for SceneCollisions<'_, '_> {
    fn shulker_collision_state(
        &mut self,
        p: [i32; 3],
    ) -> io::Result<Option<ShulkerCollisionState>> {
        self.cursor_scene().shulker_collision_state(p)
    }
}
impl LiquidCollisionWorld for SceneCollisions<'_, '_> {
    type Error = io::Error;
    fn entity_liquid_shape(&mut self, entity: EntityIdentity) -> io::Result<VoxelShape> {
        self.cursor_scene().entity_liquid_shape(entity)
    }
    fn fluid(&mut self, p: BlockPos) -> io::Result<FluidState> {
        self.cursor_scene().fluid(p)
    }
    fn entity_can_stand(&mut self, entity: EntityIdentity, fluid: FluidState) -> io::Result<bool> {
        self.cursor_scene().entity_can_stand(entity, fluid)
    }
}
impl PowderSnowWorld for SceneCollisions<'_, '_> {
    type Error = io::Error;
    fn powder_snow_entity(&mut self, entity: EntityIdentity) -> io::Result<PowderSnowEntity> {
        self.cursor_scene().powder_snow_entity(entity)
    }
    fn powder_snow_walkable_tag(&mut self, entity: EntityIdentity) -> io::Result<bool> {
        self.cursor_scene().powder_snow_walkable_tag(entity)
    }
    fn feet_are_leather_boots(&mut self, entity: EntityIdentity) -> io::Result<bool> {
        self.cursor_scene().feet_are_leather_boots(entity)
    }
}

/// A collision world without blocks: no chunk is resident, so only the
/// world border stops a body.
pub struct EmptyCollisions;

impl BlockCollisionWorld for EmptyCollisions {
    type Error = io::Error;
    type Chunk = ChunkPos;
    fn collision_chunk(&mut self, _: ChunkPos) -> io::Result<Option<ChunkPos>> {
        Ok(None)
    }
    fn missing_chunks_stay_missing(&self) -> bool {
        true
    }
    fn collision_block(&mut self, _: ChunkPos, _: BlockPos) -> io::Result<CollisionBlock> {
        Err(io::Error::other("no chunk is resident"))
    }
    fn is_suffocating(&mut self, _: ChunkPos, _: CollisionBlock, _: BlockPos) -> io::Result<bool> {
        Ok(false)
    }
    fn context_shape(
        &mut self,
        _: CollisionBlock,
        _: BlockPos,
        _: &CollisionContext<'_>,
    ) -> io::Result<VoxelShape> {
        Ok(VoxelShape::empty())
    }
}

impl EntityMovementWorld for EmptyCollisions {
    type Error = io::Error;
    fn entity_collisions(&mut self, _: EntityIdentity, _: Aabb) -> io::Result<Vec<VoxelShape>> {
        Ok(Vec::new())
    }
    fn movement_border(&mut self, _: EntityIdentity, _: Aabb) -> io::Result<Option<VoxelShape>> {
        Ok(None)
    }
}

/// Collision queries over any block lookup (test worlds without chunks):
/// every chunk is present, nothing is suffocating, no entities collide.
pub struct LookupCollisions<'w, 'r> {
    pub block: &'w dyn Fn(i32, i32, i32) -> sunrise_world::registry::BlockStateId,
    pub binding: &'w BlockCollisionRegistry<'r>,
}
impl BlockCollisionWorld for LookupCollisions<'_, '_> {
    type Error = io::Error;
    type Chunk = ChunkPos;
    fn collision_chunk(&mut self, p: ChunkPos) -> io::Result<Option<ChunkPos>> {
        Ok(Some(p))
    }
    fn collision_block(&mut self, _: ChunkPos, p: BlockPos) -> io::Result<CollisionBlock> {
        self.binding.collision_block((self.block)(p.x, p.y, p.z))
    }
    fn is_suffocating(&mut self, _: ChunkPos, _: CollisionBlock, _: BlockPos) -> io::Result<bool> {
        Ok(false)
    }
    fn context_shape(
        &mut self,
        block: CollisionBlock,
        p: BlockPos,
        context: &CollisionContext<'_>,
    ) -> io::Result<VoxelShape> {
        self.binding
            .collision_shape_with_context(self, block.state, p, context)
            .map_err(io::Error::other)
    }
}
impl EntityMovementWorld for LookupCollisions<'_, '_> {
    type Error = io::Error;
    fn entity_collisions(&mut self, _: EntityIdentity, _: Aabb) -> io::Result<Vec<VoxelShape>> {
        Ok(Vec::new())
    }
    fn movement_border(&mut self, _: EntityIdentity, _: Aabb) -> io::Result<Option<VoxelShape>> {
        Ok(None)
    }
}
impl DynamicSupportWorld for LookupCollisions<'_, '_> {
    type Error = io::Error;
    /// No block-entity data: a lookup world has no shulker box to ask, so the
    /// box collides as a shut one (`VoxelShape::block()`).
    fn shulker_is_closed(&mut self, _: [i32; 3]) -> io::Result<Option<bool>> {
        Ok(None)
    }
    fn moving_piston_shape(&mut self, _: [i32; 3]) -> io::Result<Option<VoxelShape>> {
        Ok(None)
    }
}
impl DynamicCollisionWorld for LookupCollisions<'_, '_> {
    /// No block-entity data: the block table's own shape stands in for the lid
    /// (`ShulkerBoxBlockEntity.getBoundingBox` needs a block entity).
    fn shulker_collision_state(
        &mut self,
        _: [i32; 3],
    ) -> io::Result<Option<ShulkerCollisionState>> {
        Ok(None)
    }
}
impl LiquidCollisionWorld for LookupCollisions<'_, '_> {
    type Error = io::Error;
    fn entity_liquid_shape(&mut self, _: EntityIdentity) -> io::Result<VoxelShape> {
        Ok(VoxelShape::empty())
    }
    fn fluid(&mut self, p: BlockPos) -> io::Result<FluidState> {
        FluidState::from_block(
            self.binding
                .registry()
                .state((self.block)(p.x, p.y, p.z))
                .ok_or_else(|| io::Error::other("fluid state outside registry"))?,
        )
    }
    fn entity_can_stand(&mut self, _: EntityIdentity, _: FluidState) -> io::Result<bool> {
        Ok(false)
    }
}
impl PowderSnowWorld for LookupCollisions<'_, '_> {
    type Error = io::Error;
    fn powder_snow_entity(&mut self, _: EntityIdentity) -> io::Result<PowderSnowEntity> {
        Ok(PowderSnowEntity {
            fall_distance: 0.0,
            falling_block: false,
        })
    }
    fn powder_snow_walkable_tag(&mut self, _: EntityIdentity) -> io::Result<bool> {
        Ok(false)
    }
    fn feet_are_leather_boots(&mut self, _: EntityIdentity) -> io::Result<bool> {
        Ok(false)
    }
}

#[cfg(test)]
mod piston_noclip_tests {
    use super::*;
    use sunrise_core::geometry::Direction;

    #[test]
    fn piston_noclip_is_scoped_and_restored_after_unwind() {
        assert_eq!(PISTON_NOCLIP.with(|value| value.get()), None);
        with_piston_noclip(Direction::East, || {
            assert_eq!(
                PISTON_NOCLIP.with(|value| value.get()),
                Some(Direction::East)
            );
            let _ =
                std::panic::catch_unwind(|| with_piston_noclip(Direction::West, || panic!("test")));
            assert_eq!(
                PISTON_NOCLIP.with(|value| value.get()),
                Some(Direction::East)
            );
        });
        assert_eq!(PISTON_NOCLIP.with(|value| value.get()), None);
    }
}

#[cfg(test)]
mod border_movement_tests {
    use super::*;

    /// A border 10 wide around the origin: its wall's inner face is at x = 5.
    fn border() -> BorderGeometry {
        BorderGeometry::new([0.0, 0.0], 10.0, 29_999_984).expect("a border")
    }

    /// `WorldBorder.isInsideCloseToBorder` and `WorldBorder.getCollisionShape`:
    /// a body inside close to the border collides with the border's walls.
    #[test]
    fn a_body_next_to_the_border_stops_at_its_wall() {
        // A body 0.6 wide, 0.4 blocks short of the wall, moved east into it.
        let bounds = Aabb::new(Vec3::new(4.0, 0.0, 0.0), Vec3::new(4.6, 1.8, 0.6));
        let border = border();
        let mut collisions = EntityCollisions::with_border(EmptyCollisions, &border, [4.3, 0.3]);
        let moved = collisions
            .resolve(bounds, Vec3::new(0.51, 0.0, 0.0), 0.0, false)
            .expect("the movement resolves");
        // The wall stops the body 0.4 blocks short of the whole move.
        assert!(
            (moved.x - 0.4).abs() < 1.0e-9,
            "the body was not stopped by the border: {moved:?}"
        );
    }

    /// A minecart (0.98 wide, 0.7 tall) rolling east at its top speed of 0.4 a tick, 0.11
    /// blocks short of the wall: the wall takes all but the 0.11 (`move_cart` hands the
    /// cart's x and z to `with_border`, as every entity does in `Entity.move`).
    #[test]
    fn a_minecart_sized_body_stops_at_the_border_wall() {
        // Centre x = 4.4, half width 0.49: the cart's east face is at 4.89, the wall at 5.0.
        let bounds = Aabb::new(Vec3::new(3.91, 0.0, -0.49), Vec3::new(4.89, 0.7, 0.49));
        let border = border();
        let mut collisions = EntityCollisions::with_border(EmptyCollisions, &border, [4.4, 0.0]);
        let moved = collisions
            .resolve(bounds, Vec3::new(0.4, 0.0, 0.0), 0.0, false)
            .expect("the movement resolves");
        assert!(
            (moved.x - 0.11).abs() < 1.0e-9,
            "the cart was not stopped by the border: {moved:?}"
        );
        assert_eq!(moved.z, 0.0);
    }

    /// Away from the border, the same body moves the whole way.
    #[test]
    fn a_body_away_from_the_border_moves_whole() {
        let bounds = Aabb::new(Vec3::new(0.0, 0.0, 0.0), Vec3::new(0.6, 1.8, 0.6));
        let border = border();
        let mut collisions = EntityCollisions::with_border(EmptyCollisions, &border, [0.3, 0.3]);
        let moved = collisions
            .resolve(bounds, Vec3::new(0.51, 0.0, 0.0), 0.0, false)
            .expect("the movement resolves");
        assert!(
            (moved.x - 0.51).abs() < 1.0e-9,
            "the body did not move the whole way: {moved:?}"
        );
    }
}

#[cfg(test)]
mod shulker_collision_tests {
    use super::*;
    use crate::shulker_box::{Shulker, ShulkerStatus, progress_delta_aabb};
    use sunrise_core::geometry::{Aabb, Axis, Direction, Vec3, VoxelShape};

    /// A shulker box facing up at progress 0.0 (closed): collision is a 1x1x1 block.
    #[test]
    fn shulker_closed_collision_is_full_block() {
        let shulker = Shulker {
            status: ShulkerStatus::Closed,
            progress: 0.0,
            progress_old: 0.0,
            ..Shulker::default()
        };

        let state = ShulkerCollisionState {
            previous_progress: shulker.progress_old,
            progress: shulker.progress,
        };
        let aabb = state.bounding_box(Direction::Up);

        // Closed box: height 1.0
        assert!((aabb.min(Axis::Y) - 0.0).abs() < 1.0e-9);
        assert!((aabb.max(Axis::Y) - 1.0).abs() < 1.0e-9);
        // Full horizontal extent
        assert!((aabb.min(Axis::X) - 0.0).abs() < 1.0e-9);
        assert!((aabb.max(Axis::X) - 1.0).abs() < 1.0e-9);
    }

    /// A shulker box facing up at progress 1.0 (fully open): collision is 1.5 tall.
    #[test]
    fn shulker_open_collision_grows_upward() {
        let shulker = Shulker {
            status: ShulkerStatus::Opened,
            progress: 1.0,
            progress_old: 1.0,
            ..Shulker::default()
        };

        let state = ShulkerCollisionState {
            previous_progress: shulker.progress_old,
            progress: shulker.progress,
        };
        let aabb = state.bounding_box(Direction::Up);

        // Fully open: height 1.5 (lid extends 0.5 above the block)
        assert!((aabb.min(Axis::Y) - 0.0).abs() < 1.0e-9);
        assert!((aabb.max(Axis::Y) - 1.5).abs() < 1.0e-9);
    }

    /// A shulker box halfway open: collision height is 1.25.
    #[test]
    fn shulker_half_open_collision_height() {
        let shulker = Shulker {
            status: ShulkerStatus::Opening,
            progress: 0.5,
            progress_old: 0.5,
            ..Shulker::default()
        };

        let state = ShulkerCollisionState {
            previous_progress: shulker.progress_old,
            progress: shulker.progress,
        };
        let aabb = state.bounding_box(Direction::Up);

        // Half open: height 1.25
        assert!((aabb.min(Axis::Y) - 0.0).abs() < 1.0e-9);
        assert!((aabb.max(Axis::Y) - 1.25).abs() < 1.0e-9);
    }

    /// Vanilla clip quirk: an entity whose feet are *inside* the grown lid box
    /// moving DOWN is not stopped by the box (collision only triggers when
    /// approaching from outside). An entity ABOVE the box moving DOWN is stopped.
    #[test]
    fn shulker_grown_box_allows_clip_when_inside() {
        // Box at progress 1.0: spans y=0..1.5
        let shulker = Shulker {
            status: ShulkerStatus::Opened,
            progress: 1.0,
            progress_old: 1.0,
            ..Shulker::default()
        };
        let state = ShulkerCollisionState {
            previous_progress: shulker.progress_old,
            progress: shulker.progress,
        };
        let aabb = state.bounding_box(Direction::Up);
        let box_shape = VoxelShape::from_box(aabb).expect("shulker box is a valid shape");

        // Entity box whose feet are at y=0.5 (inside the grown box), height 1.8
        let entity = Aabb::new(Vec3::new(0.2, 0.5, 0.2), Vec3::new(0.8, 2.3, 0.8));

        // Moving DOWN from inside the box: collide() should NOT stop it
        // (the entity is already intersecting the box, so the downward movement
        // sees no face to hit from above).
        let down = -0.1;
        let moved_down = box_shape.collide(Axis::Y, entity, down);
        assert!(
            (moved_down - down).abs() < 1.0e-9,
            "entity inside grown box should fall through (clip): moved_down={moved_down}, expected={down}"
        );

        // Entity box whose feet are at y=1.6 (just ABOVE the grown box)
        let entity_above = Aabb::new(Vec3::new(0.2, 1.6, 0.2), Vec3::new(0.8, 3.4, 0.8));

        // Moving DOWN from above: collide() SHOULD stop it at y=1.5
        let moved_down_above = box_shape.collide(Axis::Y, entity_above, -0.2);
        // The box's top is at y=1.5, entity bottom at 1.6, so max down is -0.1
        assert!(
            (moved_down_above - (-0.1)).abs() < 1.0e-9,
            "entity above grown box should be stopped: moved_down_above={moved_down_above}, expected=-0.1"
        );
    }

    /// An entity standing on the lid (y=1.0 when closed, y=1.5 when open)
    /// and pushed up by the lid: the lid's swept AABB pushes it along the facing.
    /// This is tested at the integration level via `push_shulker_entities`;
    /// here we only verify the swept box geometry matches vanilla's
    /// `Shulker.getProgressDeltaAabb`.
    #[test]
    fn shulker_swept_box_matches_vanilla_delta() {
        // From closed (0.0) to progress 0.5: the lid sweeps from y=0..1 (closed box)
        // to y=0..1.5 (half open), so the swept volume in world coords at position
        // [0.5, 0.0, 0.5] (bottom center of block at y=0) is y=1.0..1.5.
        let delta = progress_delta_aabb(1.0, Direction::Up as u8, 0.0, 0.5, [0.5, 0.0, 0.5]);
        assert!((delta[1] - 1.0).abs() < 1.0e-9); // minY
        assert!((delta[4] - 1.5).abs() < 1.0e-9); // maxY

        // From progress 0.5 to 1.0: swept y=1.5..2.0 in world coords
        let delta2 = progress_delta_aabb(1.0, Direction::Up as u8, 0.5, 1.0, [0.5, 0.0, 0.5]);
        assert!((delta2[1] - 1.5).abs() < 1.0e-9);
        assert!((delta2[4] - 2.0).abs() < 1.0e-9);
    }
}

#[cfg(test)]
mod section_tests {
    use super::*;

    impl SceneCollisions<'_, '_> {
        /// `cells_without_collision` as it was before it skipped sections: every cell of the box, one at a time.
        fn cells_without_collision_by_cell(&self, bounds: Aabb) -> bool {
            let (min, max) = (bounds.min_position(), bounds.max_position());
            if !min.is_finite() || !max.is_finite() {
                return false;
            }
            // The scan's cells: one past the box on every side (`block_collision_scan::cells`).
            let lo =
                BlockPos::containing(Vec3::new(min.x - 1.0e-7, min.y - 1.0e-7, min.z - 1.0e-7))
                    .offset(-1, -1, -1);
            let hi =
                BlockPos::containing(Vec3::new(max.x + 1.0e-7, max.y + 1.0e-7, max.z + 1.0e-7))
                    .offset(1, 1, 1);
            let size = |a: i32, b: i32| i64::from(b) - i64::from(a) + 1;
            let cells = size(lo.x, hi.x) * size(lo.y, hi.y) * size(lo.z, hi.z);
            if lo.x > hi.x || lo.y > hi.y || lo.z > hi.z || cells > 4096 {
                return false;
            }
            let mut column: Option<((i32, i32), Option<&crate::chunk::Chunk>)> = None;
            let mut section: Option<((i32, i32), i32, bool)> = None;
            for z in lo.z..=hi.z {
                for y in lo.y..=hi.y {
                    for x in lo.x..=hi.x {
                        let outer = [
                            x == lo.x || x == hi.x,
                            y == lo.y || y == hi.y,
                            z == lo.z || z == hi.z,
                        ];
                        let kind = outer.into_iter().filter(|&o| o).count();
                        if kind == 3 {
                            continue;
                        }
                        let at = (x >> 4, z >> 4);
                        let chunk = match column {
                            Some((c, chunk)) if c == at => chunk,
                            _ => {
                                let chunk = self.world.chunks.get(&at).map(|c| &**c);
                                column = Some((at, chunk));
                                chunk
                            }
                        };
                        // The scan passes the cells of a column that is not resident.
                        let Some(chunk) = chunk else {
                            continue;
                        };
                        if kind != 0 {
                            let reaches = match section {
                                Some((c, sy, reaches)) if c == at && sy == y >> 4 => reaches,
                                _ => {
                                    let reaches =
                                        self.cursor_scene().section_reaches_out(chunk, y >> 4);
                                    section = Some((at, y >> 4, reaches));
                                    reaches
                                }
                            };
                            if reaches {
                                return false;
                            }
                            continue;
                        }
                        if self.binding.may_collide(chunk.block(x, y, z)) {
                            return false;
                        }
                    }
                }
            }
            true
        }
    }

    /// Boxes swept through air, past torches (no collision shape), a fence (a shape
    /// reaching into the cell above) and the scene's stone: wherever the cells say no
    /// block can collide, the full resolution returns the movement, to the bit; the rest
    /// is left to it. Needs the prepared resources.
    #[test]
    fn cells_without_collision_leave_the_movement_as_resolving_does() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../.local/sunrise-client")
            .join(sunrise_core::VANILLA_VERSION);
        if !root.join("cached-collision.nbt").exists() {
            eprintln!("no prepared resources: skipped");
            return;
        }
        let assets = crate::assets::Assets::load(&root).unwrap();
        let binding = load(&root, assets.registry).unwrap();
        let mut world = World::test_scene_with_placements(&assets, &[], 3).unwrap();
        let state = |name: &str| assets.registry.default_state(name).unwrap();
        // Torches, and a fence at the bottom of a section above air.
        for x in 17..30 {
            world.set(x, 20, 20, state("minecraft:torch")).unwrap();
        }
        world.set(5, 32, 5, state("minecraft:oak_fence")).unwrap();
        let scene = SceneCollisions {
            world: &world,
            binding: &binding,
            subject: None,
        };
        // The fast path must decline an enormous volume without overflowing
        // its size calculation or beginning to walk it.
        let enormous = Aabb::new(
            Vec3::new(-1.0e9, -1.0e9, -1.0e9),
            Vec3::new(1.0e9, 1.0e9, 1.0e9),
        );
        assert!(!scene.cells_without_collision(enormous));
        // Under the fence: its section's outer cells may hold a shape reaching in.
        let under = Aabb::new(Vec3::new(5.4, 31.6, 5.4), Vec3::new(5.6, 31.8, 5.6));
        assert!(!scene.cells_without_collision(under.expand_towards(Vec3::new(0.0, 0.1, 0.0))));
        // A torch's cell, and the air just over the scene's stone floor (y 0..4).
        let torches = Aabb::new(Vec3::new(20.4, 20.1, 20.4), Vec3::new(20.6, 20.3, 20.6));
        assert!(scene.cells_without_collision(torches));
        let over_floor = Aabb::new(Vec3::new(30.4, 5.2, 30.4), Vec3::new(30.6, 5.4, 30.6));
        assert!(scene.cells_without_collision(over_floor));
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 11) as f64 / (1u64 << 53) as f64
        };
        let (mut skipped, mut resolved) = (0, 0);
        for i in 0..4000 {
            let size = if i % 2 == 0 { 0.2 } else { 0.6 };
            // Near the floor (y 0..4) and the stepped pyramid (y 4..11) for most, higher for the rest.
            let height = if i % 4 == 0 { 40.0 } else { 14.0 };
            let at = Vec3::new(next() * 80.0 - 40.0, next() * height, next() * 80.0 - 40.0);
            let bb = Aabb::new(at, Vec3::new(at.x + size, at.y + size, at.z + size));
            let reach = if i % 3 == 0 { 3.0 } else { 0.3 };
            let d = Vec3::new(
                (next() - 0.5) * reach,
                (next() - 0.5) * reach,
                (next() - 0.5) * reach,
            );
            let fast = scene.cells_without_collision(bb.expand_towards(d));
            assert_eq!(
                fast,
                scene.cells_without_collision_by_cell(bb.expand_towards(d)),
                "{bb:?} by {d:?}"
            );
            let mut full = SceneCollisions {
                world: &world,
                binding: &binding,
                subject: None,
            };
            let moved = full.resolve(bb, d, 0.0, false).unwrap();
            if fast {
                skipped += 1;
                assert_eq!(
                    moved.components().map(f64::to_bits),
                    d.components().map(f64::to_bits),
                    "{bb:?} by {d:?}"
                );
            } else {
                resolved += 1;
            }
        }
        assert!(
            skipped > 500 && resolved > 500,
            "{skipped} skipped, {resolved} resolved"
        );
    }
}

#[cfg(test)]
mod published_shape_tests {
    use super::*;
    use crate::chunk::{
        Chunk,
        block_entity::{BlockEntity, ModBlockEntity, published_shapes::PublishedShapes},
    };
    use mod_api::BlockEntityShapes;
    use sunrise_core::{geometry::Axis, nbt::Tag};
    use sunrise_world::{DATA_VERSION, registry::BlockStateId};

    /// `test:bus` and `test:other` may publish shapes in place of their declared cubes.
    /// `test:plain` declares the same cube and may not publish.
    fn binding(registry: &BlockRegistry) -> BlockCollisionRegistry<'_> {
        let empty = VoxelShape::empty();
        let (min, max) = empty.discrete_bounds();
        let axes = empty.cube_coordinate_axes();
        let bits = |axis| {
            Tag::LongArray(
                empty
                    .coordinates(axis)
                    .iter()
                    .map(|n| n.to_bits() as i64)
                    .collect(),
            )
        };
        let air = Tag::compound([
            ("canonical", Tag::Byte(0)),
            ("cube", Tag::Byte(i8::from(empty.is_cube()))),
            (
                "cube_axes",
                Tag::Byte((axes[0] as i8) | ((axes[1] as i8) << 1) | ((axes[2] as i8) << 2)),
            ),
            ("x", bits(Axis::X)),
            ("y", bits(Axis::Y)),
            ("z", bits(Axis::Z)),
            ("occupied", Tag::ByteArray(vec![])),
            ("discrete_min", Tag::IntArray(min.to_vec())),
            ("discrete_max", Tag::IntArray(max.to_vec())),
        ]);
        let cube = Tag::compound([
            ("canonical", Tag::Byte(0)),
            ("cube", Tag::Byte(1)),
            ("cube_axes", Tag::Byte(7)),
            ("x", Tag::LongArray(vec![0, 1.0f64.to_bits() as i64])),
            ("y", Tag::LongArray(vec![0, 1.0f64.to_bits() as i64])),
            ("z", Tag::LongArray(vec![0, 1.0f64.to_bits() as i64])),
            ("occupied", Tag::ByteArray(vec![1])),
            ("discrete_min", Tag::IntArray(vec![0; 3])),
            ("discrete_max", Tag::IntArray(vec![1; 3])),
        ]);
        let cached = CachedCollisionRegistry::from_nbt(
            &Tag::compound([
                ("DataVersion", Tag::Int(DATA_VERSION)),
                ("states", Tag::List(states())),
                ("shapes", Tag::List(vec![cube, air])),
                ("cached_shapes", Tag::IntArray(vec![1, 0, 0, 0, 0])),
                ("published_shapes", Tag::IntArray(vec![1, 3, 4])),
            ]),
            registry,
        )
        .unwrap();
        BlockCollisionRegistry::new(Arc::new(cached)).unwrap()
    }
    fn states() -> Vec<Tag> {
        vec![
            Tag::String("minecraft:air".into()),
            Tag::String("test:bus".into()),
            Tag::String("test:plain".into()),
            Tag::String("test:other".into()),
            Tag::compound([
                ("id", Tag::String("test:bus".into())),
                (
                    "properties",
                    Tag::compound([("lit", Tag::String("true".into()))]),
                ),
            ]),
        ]
    }
    fn registry() -> BlockRegistry {
        BlockRegistry::from_nbt(&Tag::compound([
            ("DataVersion", Tag::Int(DATA_VERSION)),
            ("states", Tag::List(states())),
            (
                "defaults",
                Tag::compound([
                    ("minecraft:air", Tag::Int(0)),
                    ("test:bus", Tag::Int(1)),
                    ("test:plain", Tag::Int(2)),
                    ("test:other", Tag::Int(3)),
                ]),
            ),
        ]))
        .unwrap()
    }
    fn publish(world: &mut World, at: (i32, i32, i32), collision: &[[f64; 6]]) {
        let mut entity = ModBlockEntity::new("test:bus".into(), Default::default());
        entity.set_shapes(Some(Arc::new(
            PublishedShapes::new(BlockEntityShapes {
                outline: vec![[0.0, 0.0, 0.0, 0.5, 0.5, 0.5]],
                collision: collision.to_vec(),
            })
            .unwrap(),
        )));
        world
            .block_entities
            .insert(at, BlockEntity::Mod(Box::new(entity)));
    }
    /// How far a body dropped from the block's top face falls, in blocks.
    fn fall(world: &World, binding: &BlockCollisionRegistry<'_>) -> f64 {
        let body = Aabb::new(Vec3::new(1.2, 65.0, 1.2), Vec3::new(1.8, 66.8, 1.8));
        let mut scene = SceneCollisions {
            world,
            binding,
            subject: None,
        };
        let fell = -scene
            .resolve(body, Vec3::new(0.0, -2.0, 0.0), 0.0, false)
            .unwrap()
            .y;
        let cursor = world.chunk_cursor(1, 0);
        let through_cursor = CursorSceneCollisions::new(&cursor, binding, None)
            .resolve(body, Vec3::new(0.0, -2.0, 0.0), 0.0, false)
            .unwrap();
        assert_eq!(
            (-through_cursor.y).to_bits(),
            fell.to_bits(),
            "through a cursor"
        );
        fell
    }

    #[test]
    fn an_outline_comes_from_the_world_it_is_asked_of() {
        let registry = registry();
        let binding = binding(&registry);
        let (mut first, mut second) = (
            World::new(BlockStateId(0), 0),
            World::new(BlockStateId(0), 0),
        );
        for world in [&mut first, &mut second] {
            world.chunks.insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            world.set(1, 64, 1, BlockStateId(1)).unwrap();
        }
        publish(&mut first, (1, 64, 1), &[]);
        let mut entity = ModBlockEntity::new("test:bus".into(), Default::default());
        entity.set_shapes(Some(Arc::new(
            PublishedShapes::new(BlockEntityShapes {
                outline: vec![[0.0, 0.0, 0.0, 1.0, 1.0, 1.0]],
                collision: vec![],
            })
            .unwrap(),
        )));
        second
            .block_entities
            .insert((1, 64, 1), BlockEntity::Mod(Box::new(entity)));
        let max = |world: &World| {
            published_outline(world, &binding, BlockStateId(1), [1, 64, 1])
                .and_then(|shape| shape.bounds())
                .map(|bounds| bounds.max(Axis::X))
        };
        assert_eq!(max(&first), Some(0.5));
        assert_eq!(max(&second), Some(1.0));
        assert_eq!(max(&World::new(BlockStateId(0), 0)), None);
    }

    #[test]
    fn a_supplied_state_reads_only_its_own_blocks_publication() {
        let registry = registry();
        let binding = binding(&registry);
        let mut world = World::new(BlockStateId(0), 0);
        world.chunks.insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        // The same block entity type can publish for both block identities.
        let bus = BlockStateId(1);
        let lit_bus = BlockStateId(4);
        let other = BlockStateId(3);
        for (x, state, height) in [(1, bus, 0.25), (2, other, 0.75)] {
            world.set(x, 64, 1, state).unwrap();
            let mut entity = ModBlockEntity::new("test:bus".into(), Default::default());
            let boxes = vec![[0.0, 0.0, 0.0, 1.0, height, 1.0]];
            entity.set_shapes(Some(Arc::new(
                PublishedShapes::new(BlockEntityShapes {
                    outline: boxes.clone(),
                    collision: boxes,
                })
                .unwrap(),
            )));
            world
                .block_entities
                .insert((x, 64, 1), BlockEntity::Mod(Box::new(entity)));
        }
        let mut scene = SceneCollisions {
            world: &world,
            binding: &binding,
            subject: None,
        };
        for (state, x, published) in [
            (bus, 1, Some(0.25)),
            (lit_bus, 1, Some(0.25)),
            (other, 2, Some(0.75)),
            (bus, 2, None),
            (other, 1, None),
        ] {
            let p = [x, 64, 1];
            assert_eq!(
                published_outline(&world, &binding, state, p)
                    .and_then(|s| s.bounds())
                    .map(|b| b.max(Axis::Y)),
                published
            );
            let height = published.unwrap_or(1.0);
            assert_eq!(
                binding
                    .collision_shape(&mut scene, state, p)
                    .unwrap()
                    .bounds()
                    .unwrap()
                    .max(Axis::Y),
                height
            );
            assert_eq!(
                binding
                    .collision_shape_with_context(
                        &mut scene,
                        state,
                        sunrise_core::position::BlockPos::new(x, 64, 1),
                        &CollisionContext::empty(false)
                    )
                    .unwrap()
                    .bounds()
                    .unwrap()
                    .max(Axis::Y),
                height
            );
        }
    }

    #[test]
    fn suffocation_reads_the_published_shape_of_a_flagged_state() {
        use sunrise_world::suffocation::{SuffocationDefinition, SuffocationRegistry};
        let registry = registry();
        let binding = Arc::new(binding(&registry));
        let definitions = ["minecraft:air", "test:bus", "test:plain", "test:other"]
            .map(|name| (name.to_owned(), SuffocationDefinition::TaggedFullCollision))
            .into();
        let causes = ["test:bus", "test:plain"].map(String::from).into();
        let suffocation = SuffocationRegistry::new(binding, &definitions, &causes).unwrap();
        let mut world = World::new(BlockStateId(0), 0);
        world.chunks.insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        world.set(1, 64, 1, BlockStateId(1)).unwrap();
        let ask = |world: &World, state, at: [i32; 3]| {
            let mut scene = SceneCollisions {
                world,
                binding: suffocation.collisions(),
                subject: None,
            };
            suffocation
                .is_suffocating(&mut scene, BlockStateId(state), at)
                .unwrap()
        };
        // Declared full cube: suffocating. A published slab is not a full block.
        assert!(ask(&world, 1, [1, 64, 1]));
        publish(&mut world, (1, 64, 1), &[[0.0, 0.0, 0.0, 1.0, 0.25, 1.0]]);
        assert!(!ask(&world, 1, [1, 64, 1]));
        publish(&mut world, (1, 64, 1), &[[0.0, 0.0, 0.0, 1.0, 1.0, 1.0]]);
        assert!(ask(&world, 1, [1, 64, 1]));
        // A state that does not publish keeps its fixed answer.
        publish(&mut world, (6, 64, 1), &[[0.0, 0.0, 0.0, 1.0, 0.25, 1.0]]);
        assert!(ask(&world, 2, [6, 64, 1]));
    }

    #[test]
    fn a_published_shape_replaces_the_declared_one_until_it_is_cleared() {
        let registry = registry();
        let binding = binding(&registry);
        let mut world = World::new(BlockStateId(0), 0);
        world.chunks.insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        world.set(1, 64, 1, BlockStateId(1)).unwrap();
        world.set(6, 64, 1, BlockStateId(2)).unwrap();
        let at = (1, 64, 1);
        // Declared: the full cube stops a body at its top face.
        assert!(fall(&world, &binding).abs() < 1e-9);
        // Published: a quarter-high slab.
        publish(&mut world, at, &[[0.0, 0.0, 0.0, 1.0, 0.25, 1.0]]);
        assert!((fall(&world, &binding) - 0.75).abs() < 1e-9);
        let outline = published_outline(&world, &binding, BlockStateId(1), [1, 64, 1]).unwrap();
        assert_eq!(outline.bounds().unwrap().max(Axis::X), 0.5);
        // A published shape reaching past its block is found from the next cell over.
        publish(&mut world, at, &[[0.0, 0.0, 0.0, 2.0, 1.0, 1.0]]);
        let side = Aabb::new(Vec3::new(3.2, 64.2, 1.2), Vec3::new(3.8, 65.0, 1.8));
        let mut scene = SceneCollisions {
            world: &world,
            binding: &binding,
            subject: None,
        };
        assert!(
            binding
                .collision_block(BlockStateId(1))
                .unwrap()
                .large_collision_shape
        );
        let moved = scene
            .resolve(side, Vec3::new(-1.0, 0.0, 0.0), 0.0, false)
            .unwrap();
        assert!((moved.x + 0.2).abs() < 1e-9, "{moved:?}");
        // A state that does not publish ignores a published value at its position.
        publish(&mut world, (6, 64, 1), &[[0.0, 0.0, 0.0, 1.0, 0.25, 1.0]]);
        assert!(published_outline(&world, &binding, BlockStateId(2), [6, 64, 1]).is_none());
        // Cleared: the declared cube again.
        world.block_entities.remove(&at);
        world.block_entities.insert(
            at,
            BlockEntity::Mod(Box::new(ModBlockEntity::new(
                "test:bus".into(),
                Default::default(),
            ))),
        );
        assert!(fall(&world, &binding).abs() < 1e-9);
        assert!(published_outline(&world, &binding, BlockStateId(1), [1, 64, 1]).is_none());
    }

    /// Parts for the tests: the answer of `rule` for each ask, counting them.
    struct Rule<F: Fn(&CollisionContext<'_>, BlockPos) -> Option<VoxelShape>> {
        asked: std::cell::Cell<usize>,
        rule: F,
    }
    impl<F: Fn(&CollisionContext<'_>, BlockPos) -> Option<VoxelShape>>
        sunrise_world::part_collision::PartShapes for Rule<F>
    {
        fn shape(
            &self,
            _: BlockStateId,
            position: BlockPos,
            context: &CollisionContext<'_>,
            _: &mut dyn FnMut() -> &'static [&'static str],
        ) -> Option<VoxelShape> {
            self.asked.set(self.asked.get() + 1);
            (self.rule)(context, position)
        }
    }
    fn rule<F: Fn(&CollisionContext<'_>, BlockPos) -> Option<VoxelShape>>(
        rule: F,
    ) -> std::rc::Rc<Rule<F>> {
        std::rc::Rc::new(Rule {
            asked: Default::default(),
            rule,
        })
    }
    fn slab(top: f64) -> VoxelShape {
        VoxelShape::from_box(Aabb::new(Vec3::ZERO, Vec3::new(1.0, top, 1.0))).unwrap()
    }
    /// How far the mover `id`, dropped onto the top face of the block at (6, 64, 1) and given
    /// `context`, falls: the same drop as `fall`, onto the declared cube of state 2.
    fn fall_onto_plain(
        world: &World,
        binding: &BlockCollisionRegistry<'_>,
        id: u32,
        context: CollisionContext<'_>,
    ) -> f64 {
        let body = Aabb::new(Vec3::new(6.2, 65.0, 1.2), Vec3::new(6.8, 66.8, 1.8));
        let mut scene = SceneCollisions {
            world,
            binding,
            subject: None,
        };
        -crate::moving_colliders::as_mover(id, || {
            scene
                .resolve_with_context(body, Vec3::new(0.0, -2.0, 0.0), 0.0, false, context)
                .unwrap()
        })
        .y
    }
    fn plain_world() -> World {
        let mut world = World::new(BlockStateId(0), 0);
        world.chunks.insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        world.set(1, 64, 1, BlockStateId(1)).unwrap();
        world.set(6, 64, 1, BlockStateId(2)).unwrap();
        world
    }
    fn player(id: u64, y: f64, descending: bool) -> CollisionContext<'static> {
        CollisionContext::for_entity(
            CollisionEntity {
                identity: EntityIdentity(id),
                kind: sunrise_world::collision_context::EntityContextKind::Player,
                y,
                descending,
                main_hand: None,
            },
            false,
        )
    }

    #[test]
    fn a_part_gives_the_entity_that_asks_its_own_shape() {
        let registry = registry();
        let binding = binding(&registry);
        binding.set_part_states([BlockStateId(2)]);
        let world = plain_world();
        // Belt-like: the carried entity (7) gets the full block, anything else a clipped slab.
        let parts = rule(|_, _| {
            Some(if crate::moving_colliders::mover() == 7 {
                VoxelShape::block()
            } else {
                slab(0.25)
            })
        });
        let _in = sunrise_world::part_collision::InParts::enter(parts.clone());
        assert!(fall_onto_plain(&world, &binding, 7, player(0, 65.0, false)).abs() < 1e-9);
        assert!((fall_onto_plain(&world, &binding, 8, player(0, 65.0, false)) - 0.75).abs() < 1e-9);
        assert!(parts.asked.get() > 0);
        // The cell's cached shape stays the empty-context answer: a state that opts in is
        // still scanned for in the cells around its own, and never counts as empty.
        let block = binding.collision_block(BlockStateId(2)).unwrap();
        assert!(block.large_collision_shape && !block.empty_shape);
    }

    #[test]
    fn a_state_that_does_not_opt_in_is_never_asked() {
        let registry = registry();
        let binding = binding(&registry);
        let world = plain_world();
        let parts = rule(|_, _| Some(slab(0.25)));
        // No part installed: the declared cube.
        assert!(fall_onto_plain(&world, &binding, 7, player(0, 65.0, false)).abs() < 1e-9);
        // Parts installed, the state not marked: the declared cube, and no ask.
        {
            let _in = sunrise_world::part_collision::InParts::enter(parts.clone());
            assert!(fall_onto_plain(&world, &binding, 7, player(0, 65.0, false)).abs() < 1e-9);
            assert_eq!(parts.asked.get(), 0);
            let block = binding.collision_block(BlockStateId(2)).unwrap();
            assert!(!block.large_collision_shape);
        }
        // Marked, then not: the marking is replaced, not added to.
        binding.set_part_states([BlockStateId(2)]);
        binding.set_part_states([]);
        let _in = sunrise_world::part_collision::InParts::enter(parts.clone());
        assert!(fall_onto_plain(&world, &binding, 7, player(0, 65.0, false)).abs() < 1e-9);
        assert_eq!(parts.asked.get(), 0);
        // Parts installed on this thread only: the guard puts the previous ones back.
        drop(_in);
        binding.set_part_states([BlockStateId(2)]);
        assert!(fall_onto_plain(&world, &binding, 7, player(0, 65.0, false)).abs() < 1e-9);
    }

    #[test]
    fn a_part_reads_is_above_and_descending_as_powder_snow_does() {
        let registry = registry();
        let binding = binding(&registry);
        binding.set_part_states([BlockStateId(2)]);
        let world = plain_world();
        let parts = rule(|context, position| {
            Some(
                if context.is_above(&VoxelShape::block(), position, false)
                    && !context.is_descending()
                {
                    VoxelShape::block()
                } else {
                    VoxelShape::empty()
                },
            )
        });
        let _in = sunrise_world::part_collision::InParts::enter(parts);
        // Above the block and upright: it holds the body. Descending, or below its top: it is
        // empty and the body drops the whole 2 blocks.
        assert!(fall_onto_plain(&world, &binding, 7, player(0, 65.0, false)).abs() < 1e-9);
        assert!((fall_onto_plain(&world, &binding, 7, player(0, 65.0, true)) - 2.0).abs() < 1e-9);
        assert!((fall_onto_plain(&world, &binding, 7, player(0, 64.5, false)) - 2.0).abs() < 1e-9);
    }

    #[test]
    fn none_keeps_a_published_shape_and_some_replaces_it() {
        let registry = registry();
        let binding = binding(&registry);
        binding.set_part_states([BlockStateId(1)]);
        let mut world = plain_world();
        publish(&mut world, (1, 64, 1), &[[0.0, 0.0, 0.0, 1.0, 0.25, 1.0]]);
        let answer = std::rc::Rc::new(std::cell::RefCell::new(None::<VoxelShape>));
        let given = answer.clone();
        let parts = rule(move |_, _| given.borrow().clone());
        let _in = sunrise_world::part_collision::InParts::enter(parts);
        // `None`: the published slab stands.
        assert!((fall(&world, &binding) - 0.75).abs() < 1e-9);
        // `Some`: the cube replaces it for the query.
        *answer.borrow_mut() = Some(VoxelShape::block());
        assert!(fall(&world, &binding).abs() < 1e-9);
    }

    #[test]
    #[should_panic(expected = "ChunkCursor bound to a different World")]
    fn a_cursor_of_another_world_is_refused() {
        let registry = registry();
        let binding = binding(&registry);
        let scene = World::new(BlockStateId(0), 0);
        let other = World::new(BlockStateId(0), 0);
        let cursor = other.chunk_cursor(0, 0);
        let _ = CursorSceneCollisions::with_optional_cursor(&scene, Some(&cursor), &binding, None);
    }
}
