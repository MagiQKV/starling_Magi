//! Entity.collide collection order and step resolution over a collision world.
//! Travel, velocity, grounded flags and inside-block effects remain caller work.
use crate::{
    block_collision_scan::{
        BlockCollisionScan, BlockCollisionWorld, CollisionScanError, scan_cells,
    },
    collision_context::CollisionContext,
    entity_obstruction::EntityIdentity,
};
use sunrise_core::geometry::{
    Aabb, Axis, MovementCollider, Vec3, VoxelShape, entity_collision_bounds,
    oriented::OrientedCollider, try_resolve_step_movement_colliders_into,
};

/// How far below the feet `Entity.getAvailableSpaceBelow` looks for ground.
const GROUND_RANGE: f64 = 1.0;
const MAX_RETAINED_SHAPE_BYTES: usize = 64 * 1024;

pub trait EntityMovementWorld {
    type Error;
    /// Return native-selected entity shapes in query order. Selection occurs
    /// once, even for zero movement, and the list is reused during stepping.
    fn entity_collisions(
        &mut self,
        entity: EntityIdentity,
        bounds: Aabb,
    ) -> Result<Vec<VoxelShape>, Self::Error>;
    /// Obtain the border, check isInsideCloseToBorder and fetch its shape only
    /// when applicable. Called before block iteration for each collision query.
    fn movement_border(
        &mut self,
        entity: EntityIdentity,
        bounds: Aabb,
    ) -> Result<Option<VoxelShape>, Self::Error>;
    /// The moving colliders meeting `bounds` that the entity collides with: boxes that are
    /// oriented in the world (a mod entity's `set_collider`), which no `VoxelShape` holds.
    /// Selected once with the entity shapes, and appended to `out`, which the caller owns and
    /// reuses so a move allocates nothing. A world with none appends none.
    fn moving_colliders(
        &mut self,
        _entity: EntityIdentity,
        _bounds: Aabb,
        _out: &mut Vec<OrientedCollider>,
    ) -> Result<(), Self::Error> {
        Ok(())
    }
    /// Allocation-free check matching `!self.entity_collisions(entity, bounds)?.is_empty()`.
    fn has_entity_collision(
        &mut self,
        entity: EntityIdentity,
        bounds: Aabb,
    ) -> Result<bool, Self::Error> {
        Ok(!self.entity_collisions(entity, bounds)?.is_empty())
    }
    /// Allocation-free check matching whether any `moving_colliders` entry intersects `bounds`.
    fn has_moving_collider(
        &mut self,
        entity: EntityIdentity,
        bounds: Aabb,
    ) -> Result<bool, Self::Error> {
        let mut colliders = Colliders::take();
        self.moving_colliders(entity, bounds, &mut colliders.0)?;
        Ok(colliders
            .0
            .iter()
            .any(|collider| collider.intersects(bounds)))
    }
}

thread_local! {
    /// The colliders of the move in progress, kept between moves: a move that meets some
    /// allocates nothing once the list has grown to fit.
    static COLLIDERS: std::cell::RefCell<Vec<OrientedCollider>> =
        const { std::cell::RefCell::new(Vec::new()) };
    /// The collected movement colliders (unit cubes + voxel shapes) of the move in progress,
    /// kept between queries so repeated entity moves allocate no scratch vector.
    static MOVEMENT_COLLIDERS: std::cell::RefCell<Vec<MovementCollider>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// A move's list of colliders, borrowed from the thread's reusable one and given back empty.
struct Colliders(Vec<OrientedCollider>);

impl Colliders {
    fn take() -> Self {
        Self(COLLIDERS.with(|list| std::mem::take(&mut *list.borrow_mut())))
    }
}

impl Drop for Colliders {
    fn drop(&mut self) {
        self.0.clear();
        COLLIDERS.with(|list| *list.borrow_mut() = std::mem::take(&mut self.0));
    }
}

/// A movement query's scratch collider list, borrowed from the thread's reusable one and given
/// back empty.
struct MovementColliders(Vec<MovementCollider>);

impl MovementColliders {
    fn take() -> Self {
        Self(MOVEMENT_COLLIDERS.with(|list| std::mem::take(&mut *list.borrow_mut())))
    }
}

impl Drop for MovementColliders {
    fn drop(&mut self) {
        if self.0.capacity() <= MAX_RETAINED_SHAPE_BYTES / std::mem::size_of::<MovementCollider>() {
            self.0.clear();
            MOVEMENT_COLLIDERS.with(|list| *list.borrow_mut() = std::mem::take(&mut self.0));
        }
    }
}

pub struct MovementRequest<'a> {
    pub entity: EntityIdentity,
    /// Captured context for this entity. Experimental minecart exclusions need
    /// their separate context layer; ordinary captured contexts are supported.
    pub context: CollisionContext<'a>,
    pub bounds: Aabb,
    pub movement: Vec3,
    pub max_step: f32,
    pub on_ground: bool,
    /// Per block scan, including skipped cursor cells.
    pub candidate_budget: usize,
}

pub fn resolve_world_movement<W, E>(
    world: &mut W,
    request: MovementRequest<'_>,
) -> Result<Vec3, CollisionScanError<E>>
where
    W: BlockCollisionWorld<Error = E> + EntityMovementWorld<Error = E>,
{
    let entities = world
        .entity_collisions(
            request.entity,
            entity_collision_bounds(request.movement, request.bounds, request.max_step),
        )
        .map_err(CollisionScanError::World)?;
    let mut colliders = Colliders::take();
    world
        .moving_colliders(
            request.entity,
            entity_collision_bounds(request.movement, request.bounds, request.max_step),
            &mut colliders.0,
        )
        .map_err(CollisionScanError::World)?;
    // Vanilla walks the whole box a movement expands to with no candidate
    // counter, so a movement big enough to pass the caller's budget is slow
    // there, never fatal (#6124: a legal movement_speed of 400 crossed more
    // than a million cells on a diagonal and aborted the game). The budget
    // only has to cover the cells both queries of a step can visit: the
    // sweep, and the step's own box raised by max_step.
    let sweep = request
        .bounds
        .expand_towards(request.movement)
        .expand_towards(Vec3::new(0.0, f64::from(request.max_step.max(0.0)), 0.0));
    let candidate_budget = scan_cells(sweep).map_or(request.candidate_budget, |cells| {
        cells.max(request.candidate_budget)
    });
    let mut shapes = MovementColliders::take();
    try_resolve_step_movement_colliders_into(
        request.movement,
        request.bounds,
        request.max_step,
        request.on_ground,
        &colliders.0,
        &mut shapes.0,
        |bounds, shapes| {
            shapes.extend(entities.iter().cloned().map(MovementCollider::Voxel));
            if let Some(border) = world
                .movement_border(request.entity, bounds)
                .map_err(CollisionScanError::World)?
            {
                shapes.push(MovementCollider::Voxel(border));
            }
            BlockCollisionScan::collect_colliders(
                world,
                request.context,
                bounds,
                candidate_budget,
                shapes,
            )
        },
    )
}

/// Entity-bearing CollisionGetter.noCollision, with block/context selection
/// supplied by the caller (including an always-fluid context when requested).
/// Native short-circuits blocks, then entity selection, then border geometry.
pub struct CollisionCheckRequest<'a> {
    pub entity: EntityIdentity,
    pub context: CollisionContext<'a>,
    pub bounds: Aabb,
    pub candidate_budget: usize,
}
pub fn no_world_collision<W, E>(
    world: &mut W,
    request: CollisionCheckRequest<'_>,
) -> Result<bool, CollisionScanError<E>>
where
    W: BlockCollisionWorld<Error = E> + EntityMovementWorld<Error = E>,
{
    if BlockCollisionScan::any_collision(
        world,
        request.context,
        request.bounds,
        false,
        request.candidate_budget,
    )? {
        return Ok(false);
    }
    if world
        .has_entity_collision(request.entity, request.bounds)
        .map_err(CollisionScanError::World)?
    {
        return Ok(false);
    }
    if world
        .has_moving_collider(request.entity, request.bounds)
        .map_err(CollisionScanError::World)?
    {
        return Ok(false);
    }
    if let Some(border) = world
        .movement_border(request.entity, request.bounds)
        .map_err(CollisionScanError::World)?
    {
        return border
            .intersects_aabb(request.bounds)
            .map(|overlap| !overlap)
            .map_err(CollisionScanError::Shape);
    }
    Ok(true)
}

/// `ServerPlayerGameMode.isInRangeOfGround`: nothing collides with the body and
/// `Entity.getAvailableSpaceBelow(1.0)` is less than a block, so a player who
/// keeps flying through a game mode change lands when standing on the ground.
///
/// shortcut: entity colliders stay out, as in the rest of this collision world,
/// so standing on a boat counts as air; upgrade when that must count as ground.
pub fn in_range_of_ground<W, E>(world: &mut W, bounds: Aabb) -> bool
where
    W: BlockCollisionWorld<Error = E> + EntityMovementWorld<Error = E>,
{
    // getAvailableSpaceBelow collects the colliders of the box one block under the feet.
    let below = bounds.move_by(Vec3::new(0.0, -GROUND_RANGE, 0.0));
    let reach = Aabb::new(below.min_position(), bounds.max_position());
    let mut colliders = MovementColliders::take();
    if BlockCollisionScan::collect_colliders(
        world,
        CollisionContext::empty(false),
        reach,
        1_000_000,
        &mut colliders.0,
    )
    .is_err()
    {
        return false;
    }
    in_range_of_ground_among(bounds, &colliders.0)
}

/// The collider half: `collectAllColliders(body).isEmpty()` and `Shapes.collide`
/// one block down from the body.
fn in_range_of_ground_among(bounds: Aabb, colliders: &[MovementCollider]) -> bool {
    if (!bounds.min_position().is_finite() || !bounds.max_position().is_finite())
        && VoxelShape::from_box(bounds).is_err()
    {
        return false;
    }
    if colliders
        .iter()
        .any(|collider| collider.intersects_aabb(bounds).unwrap_or(true))
    {
        return false;
    }
    -VoxelShape::collide_each(colliders, -GROUND_RANGE, |collider, amount| {
        collider.collide(Axis::Y, bounds, amount)
    }) < GROUND_RANGE
}

#[cfg(test)]
mod movement_scratch_tests {
    use super::ground_range_tests::{block, body};
    use super::*;

    #[test]
    fn oversized_shape_scan_keeps_its_result_and_releases_scratch() {
        use crate::{block_collision_scan::CollisionBlock, registry::BlockStateId};
        use std::convert::Infallible;
        use sunrise_core::position::{BlockPos, ChunkPos};

        #[derive(Default)]
        struct Floor {
            shapes: usize,
            obstacle_after: Option<usize>,
        }

        const OBSTACLE: BlockPos = BlockPos::new(80, 1, 80);

        impl BlockCollisionWorld for Floor {
            type Error = Infallible;
            type Chunk = ();

            fn collision_chunk(&mut self, _: ChunkPos) -> Result<Option<()>, Infallible> {
                Ok(Some(()))
            }

            fn collision_block(
                &mut self,
                _: (),
                pos: BlockPos,
            ) -> Result<CollisionBlock, Infallible> {
                Ok(CollisionBlock {
                    state: BlockStateId(0),
                    large_collision_shape: false,
                    moving_piston: false,
                    empty_shape: pos.y != 0 && pos != OBSTACLE,
                })
            }

            fn is_suffocating(
                &mut self,
                _: (),
                _: CollisionBlock,
                _: BlockPos,
            ) -> Result<bool, Infallible> {
                Ok(false)
            }

            fn context_shape(
                &mut self,
                _: CollisionBlock,
                pos: BlockPos,
                _: &CollisionContext<'_>,
            ) -> Result<VoxelShape, Infallible> {
                if pos == OBSTACLE {
                    self.obstacle_after = Some(self.shapes);
                }
                self.shapes += 1;
                Ok(block(0.0, 0.0, 0.0))
            }
        }

        impl EntityMovementWorld for Floor {
            type Error = Infallible;

            fn entity_collisions(
                &mut self,
                _: EntityIdentity,
                _: Aabb,
            ) -> Result<Vec<VoxelShape>, Infallible> {
                Ok(Vec::new())
            }

            fn movement_border(
                &mut self,
                _: EntityIdentity,
                _: Aabb,
            ) -> Result<Option<VoxelShape>, Infallible> {
                Ok(None)
            }
        }

        let mut floor = Floor::default();
        let resolve = |floor: &mut Floor, stride| {
            resolve_world_movement(
                floor,
                MovementRequest {
                    entity: EntityIdentity(0),
                    context: CollisionContext::empty(false),
                    bounds: body(1.0),
                    movement: Vec3::new(stride, -0.125, stride),
                    max_step: 0.0,
                    on_ground: true,
                    candidate_budget: 0,
                },
            )
            .unwrap()
        };
        let retained = || {
            MOVEMENT_COLLIDERS.with(|scratch| {
                scratch.borrow().capacity() * std::mem::size_of::<MovementCollider>()
            })
        };
        assert_eq!(resolve(&mut floor, 0.25), Vec3::new(0.25, 0.0, 0.25));
        assert!((1..=MAX_RETAINED_SHAPE_BYTES).contains(&retained()));
        floor.shapes = 0;
        assert_eq!(resolve(&mut floor, 80.0), Vec3::new(80.0, 0.0, 79.4));
        assert!(
            floor.obstacle_after.unwrap() * std::mem::size_of::<MovementCollider>()
                > MAX_RETAINED_SHAPE_BYTES
        );
        assert!(retained() <= MAX_RETAINED_SHAPE_BYTES);
        assert_eq!(resolve(&mut floor, 0.25), Vec3::new(0.25, 0.0, 0.25));
        assert!((1..=MAX_RETAINED_SHAPE_BYTES).contains(&retained()));
    }
}

#[cfg(test)]
mod ground_range_tests {
    use super::*;

    /// A full block's collision shape, in world coordinates.
    pub(super) fn block(x: f64, y: f64, z: f64) -> VoxelShape {
        let corner = |dx, dy, dz| Vec3::new(x + dx, y + dy, z + dz);
        VoxelShape::from_box(Aabb::new(corner(0.0, 0.0, 0.0), corner(1.0, 1.0, 1.0)))
            .expect("a unit cube")
    }

    /// A player's box, feet at `y`.
    pub(super) fn body(y: f64) -> Aabb {
        Aabb::new(Vec3::new(0.0, y, 0.0), Vec3::new(0.6, y + 1.8, 0.6))
    }

    /// The floor is within the block below the feet: in range, so a flying
    /// player lands.
    #[test]
    fn a_body_on_or_near_the_floor_is_in_range_of_ground() {
        let floor = MovementCollider::Voxel(block(0.0, 0.0, 0.0));
        let unit = MovementCollider::UnitCube(sunrise_core::position::BlockPos::new(0, 0, 0));
        let slab = VoxelShape::from_box(Aabb::new(Vec3::ZERO, Vec3::new(1.0, 0.5, 1.0))).unwrap();
        let translated =
            MovementCollider::TranslatedVoxel(sunrise_core::position::BlockPos::new(0, 0, 0), slab);
        assert!(in_range_of_ground_among(
            body(1.0),
            std::slice::from_ref(&floor)
        ));
        assert!(in_range_of_ground_among(
            body(1.0),
            std::slice::from_ref(&unit)
        ));
        assert!(in_range_of_ground_among(body(1.0), &[translated]));
        // Hovering half a block up: the ground is still within its reach.
        assert!(in_range_of_ground_among(body(1.5), &[floor]));
        assert!(in_range_of_ground_among(body(1.5), &[unit]));
    }

    /// Nothing within a block below the feet: mid-air, so the player keeps
    /// flying.
    #[test]
    fn a_body_high_in_the_air_is_not_in_range_of_ground() {
        let floor = MovementCollider::Voxel(block(0.0, 0.0, 0.0));
        assert!(!in_range_of_ground_among(body(10.0), &[floor]));
        assert!(!in_range_of_ground_among(body(10.0), &[]));
    }

    /// A body inside a block is not standing on ground.
    #[test]
    fn a_body_inside_a_block_is_not_in_range_of_ground() {
        let floor = MovementCollider::Voxel(block(0.0, 0.0, 0.0));
        assert!(!in_range_of_ground_among(body(0.5), &[floor]));
        assert!(!in_range_of_ground_among(
            body(0.5),
            &[MovementCollider::UnitCube(
                sunrise_core::position::BlockPos::new(0, 0, 0)
            )]
        ));
    }

    /// A shape error during the body-intersection check fails conservatively.
    #[test]
    fn shape_error_in_body_check_fails_conservatively() {
        let dense = VoxelShape::from_grid(
            [
                (0..=1024).map(|i| i as f64 / 1024.0).collect(),
                (0..=1024).map(|i| i as f64 / 1024.0).collect(),
                vec![0.0, 1.0],
            ],
            &vec![true; 1024 * 1024],
        )
        .unwrap();
        let colliding_err = MovementCollider::TranslatedVoxel(
            sunrise_core::position::BlockPos::new(0, 0, 0),
            dense,
        );
        let floor = MovementCollider::UnitCube(sunrise_core::position::BlockPos::new(0, -1, 0));
        let probe = Aabb::new(Vec3::new(0.0, 0.0, 0.125), Vec3::new(1.0, 1.0, 0.875));
        assert_eq!(
            colliding_err.intersects_aabb(probe),
            Err(sunrise_core::geometry::ShapeError::TooLarge)
        );
        assert!(in_range_of_ground_among(
            probe,
            std::slice::from_ref(&floor)
        ));
        assert!(!in_range_of_ground_among(probe, &[colliding_err, floor]));
    }

    #[test]
    fn no_world_collision_honours_active_shove_exemption() {
        use crate::{
            block_collision_scan::CollisionBlock,
            moving_colliders::{Placed, Prepared, Shove, any_near_intersecting, in_level, near},
            registry::BlockStateId,
        };
        use sunrise_core::{
            geometry::oriented::{ColliderBoxes, OrientedCollider},
            position::{BlockPos, ChunkPos},
        };

        struct EmptyBlocks;
        impl BlockCollisionWorld for EmptyBlocks {
            type Error = std::convert::Infallible;
            type Chunk = ();
            fn collision_chunk(&mut self, _: ChunkPos) -> Result<Option<()>, Self::Error> {
                Ok(None)
            }
            fn collision_block(
                &mut self,
                _: (),
                _: BlockPos,
            ) -> Result<CollisionBlock, Self::Error> {
                Ok(CollisionBlock {
                    state: BlockStateId(0),
                    large_collision_shape: false,
                    moving_piston: false,
                    empty_shape: true,
                })
            }
            fn is_suffocating(
                &mut self,
                _: (),
                _: CollisionBlock,
                _: BlockPos,
            ) -> Result<bool, Self::Error> {
                Ok(false)
            }
            fn context_shape(
                &mut self,
                _: CollisionBlock,
                _: BlockPos,
                _: &CollisionContext<'_>,
            ) -> Result<VoxelShape, Self::Error> {
                Ok(VoxelShape::empty())
            }
        }
        impl EntityMovementWorld for EmptyBlocks {
            type Error = std::convert::Infallible;
            fn entity_collisions(
                &mut self,
                _: EntityIdentity,
                _: Aabb,
            ) -> Result<Vec<VoxelShape>, Self::Error> {
                Ok(Vec::new())
            }
            fn movement_border(
                &mut self,
                _: EntityIdentity,
                _: Aabb,
            ) -> Result<Option<VoxelShape>, Self::Error> {
                Ok(None)
            }
            fn moving_colliders(
                &mut self,
                entity: EntityIdentity,
                bounds: Aabb,
                out: &mut Vec<OrientedCollider>,
            ) -> Result<(), Self::Error> {
                near(entity, bounds, out);
                Ok(())
            }
            fn has_entity_collision(
                &mut self,
                _: EntityIdentity,
                _: Aabb,
            ) -> Result<bool, Self::Error> {
                Ok(false)
            }
            fn has_moving_collider(
                &mut self,
                entity: EntityIdentity,
                bounds: Aabb,
            ) -> Result<bool, Self::Error> {
                Ok(any_near_intersecting(entity, bounds))
            }
        }

        let unit = |id: u32| Placed {
            id,
            collider: OrientedCollider::new(
                sunrise_core::geometry::oriented::Frame::translation(Vec3::ZERO),
                std::sync::Arc::new(ColliderBoxes::new(vec![Aabb::new(
                    Vec3::ZERO,
                    Vec3::new(1.0, 1.0, 1.0),
                )])),
            ),
            exempt: Vec::new(),
        };
        let probe = Aabb::new(Vec3::new(0.2, 0.2, 0.2), Vec3::new(0.8, 0.8, 0.8));
        let req = || CollisionCheckRequest {
            entity: EntityIdentity(5),
            context: CollisionContext::empty(false),
            bounds: probe,
            candidate_budget: 1000,
        };

        in_level(Prepared::new(vec![unit(41)]), || {
            assert!(!no_world_collision(&mut EmptyBlocks, req()).unwrap());
            let _shove = Shove::enter(5, 41);
            assert!(
                no_world_collision(&mut EmptyBlocks, req()).unwrap(),
                "box must be free while only the shoving collider overlaps it"
            );
        });
        in_level(Prepared::new(vec![unit(41), unit(42)]), || {
            let _shove = Shove::enter(5, 41);
            assert!(
                !no_world_collision(&mut EmptyBlocks, req()).unwrap(),
                "unrelated collider at the same spot must still block"
            );
        });
    }
}
