//! Entity geometry helpers operating on an already selected collider list.
use super::{Aabb, Axis, ShapeError, Vec3, VoxelShape, oriented::OrientedCollider};
use crate::position::BlockPos;

/// A static collision shape, an untranslated block shape at a world block
/// position, or an untranslated full-block unit cube participating in movement
/// collision and step-up height collection.
#[derive(Clone, Debug)]
pub enum MovementCollider {
    /// A full 1×1×1 block at this world position (`VoxelShape::block()` moved
    /// by `Vec3::from_block(pos)`), stored without allocating or cloning a
    /// translated [`VoxelShape`].
    UnitCube(BlockPos),
    /// A non-cube block shape at this world position (`shape.moved(Vec3::from_block(pos))`),
    /// stored without allocating a translated [`VoxelShape`].
    TranslatedVoxel(BlockPos, VoxelShape),
    Voxel(VoxelShape),
}

impl MovementCollider {
    #[inline]
    pub fn collide(&self, axis: Axis, aabb: Aabb, amount: f64) -> f64 {
        self.collide_axis(axis, aabb, amount)
    }
    #[inline]
    pub fn intersects_aabb(&self, aabb: Aabb) -> Result<bool, ShapeError> {
        match self {
            Self::UnitCube(pos) => {
                VoxelShape::block_ref().intersects_aabb_at(Vec3::from_block(*pos), aabb)
            }
            Self::TranslatedVoxel(pos, shape) => {
                shape.intersects_aabb_at(Vec3::from_block(*pos), aabb)
            }
            Self::Voxel(shape) => shape.intersects_aabb(aabb),
        }
    }
}

trait Collider {
    fn collide_axis(&self, axis: Axis, aabb: Aabb, amount: f64) -> f64;
    fn for_each_y_coordinate(&self, f: impl FnMut(f64) -> bool);
}

impl<S: std::borrow::Borrow<VoxelShape>> Collider for S {
    #[inline]
    fn collide_axis(&self, axis: Axis, aabb: Aabb, amount: f64) -> f64 {
        self.borrow().collide(axis, aabb, amount)
    }
    #[inline]
    fn for_each_y_coordinate(&self, mut f: impl FnMut(f64) -> bool) {
        for &coordinate in self.borrow().coordinates(Axis::Y) {
            if !f(coordinate) {
                break;
            }
        }
    }
}

impl Collider for MovementCollider {
    #[inline]
    fn collide_axis(&self, axis: Axis, aabb: Aabb, amount: f64) -> f64 {
        match self {
            Self::UnitCube(pos) => VoxelShape::collide_unit_cube(axis, aabb, *pos, amount),
            Self::TranslatedVoxel(pos, shape) => {
                shape.collide_at(Vec3::from_block(*pos), axis, aabb, amount)
            }
            Self::Voxel(shape) => shape.collide(axis, aabb, amount),
        }
    }
    #[inline]
    fn for_each_y_coordinate(&self, mut f: impl FnMut(f64) -> bool) {
        match self {
            Self::UnitCube(pos) => {
                let y = f64::from(pos.y);
                if f(y) {
                    let _ = f(y + 1.0);
                }
            }
            Self::TranslatedVoxel(pos, shape) => {
                let y = f64::from(pos.y);
                for &coordinate in shape.coordinates(Axis::Y) {
                    if !f(coordinate + y) {
                        break;
                    }
                }
            }
            Self::Voxel(shape) => {
                for &coordinate in shape.coordinates(Axis::Y) {
                    if !f(coordinate) {
                        break;
                    }
                }
            }
        }
    }
}

/// BlockGetter's floor-height decision for caller-selected collision shapes.
/// The lower block is queried lazily only if the current shape is empty.
pub fn block_floor_height<'s>(shape: &VoxelShape, below: impl FnOnce() -> &'s VoxelShape) -> f64 {
    if !shape.is_empty() {
        return shape.max(Axis::Y);
    }
    let height = below().max(Axis::Y);
    if height >= 1.0 {
        height - 1.0
    } else {
        f64::NEG_INFINITY
    }
}

/// Bounds used once by Entity.collide to select entity collisions. The same
/// entity list is reused for both subsequent block/world-border queries.
pub fn entity_collision_bounds(movement: Vec3, aabb: Aabb, max_step: f32) -> Aabb {
    aabb.expand_towards(movement)
        .expand_towards(Vec3::new(0.0, max_step as f64, 0.0))
}

/// Resolve Entity.collide's initial movement and complete step-up decision.
///
/// `collect` supplies vanilla-equivalent colliders for each requested bound,
/// including the previously selected entity shapes, applicable world border,
/// and context-dependent block shapes in vanilla order. It is called for the
/// initial movement (unless its squared length is zero), then at most once
/// more if stepping is eligible. Entity collision selection and movement's
/// grounding/velocity/inside-block side effects belong to the caller.
pub fn resolve_step_movement<'s>(
    movement: Vec3,
    aabb: Aabb,
    max_step: f32,
    on_ground: bool,
    mut collect: impl FnMut(Aabb) -> Vec<&'s VoxelShape>,
) -> Vec3 {
    try_resolve_step_movement(movement, aabb, max_step, on_ground, |bounds| {
        Ok::<_, std::convert::Infallible>(collect(bounds))
    })
    .unwrap_or_else(|never| match never {})
}

/// The same movement/step decision with fallible, owned or borrowed collider
/// collections. A provider failure stops before the next query and returns no
/// movement result. Existing world-query side effects are not rolled back.
pub fn try_resolve_step_movement<S: std::borrow::Borrow<VoxelShape>, E>(
    movement: Vec3,
    aabb: Aabb,
    max_step: f32,
    on_ground: bool,
    collect: impl FnMut(Aabb) -> Result<Vec<S>, E>,
) -> Result<Vec3, E> {
    try_resolve_step_movement_oriented(movement, aabb, max_step, on_ground, &[], collect)
}

/// The same decision with moving colliders beside the shapes: boxes that are oriented in the
/// world. They are selected once by the caller, like the entity shapes, and take part in every
/// axis of the movement and in the step-up heights. With none, the answer is exactly
/// [`try_resolve_step_movement`]'s.
pub fn try_resolve_step_movement_oriented<S: std::borrow::Borrow<VoxelShape>, E>(
    movement: Vec3,
    aabb: Aabb,
    max_step: f32,
    on_ground: bool,
    oriented: &[OrientedCollider],
    mut collect: impl FnMut(Aabb) -> Result<Vec<S>, E>,
) -> Result<Vec3, E> {
    let mut shapes = Vec::new();
    try_resolve_step_movement_oriented_into(
        movement,
        aabb,
        max_step,
        on_ground,
        oriented,
        &mut shapes,
        |bounds, out| {
            *out = collect(bounds)?;
            Ok(())
        },
    )
}

/// [`try_resolve_step_movement_oriented`] reusing the caller's `shapes` buffer across queries
/// so repeated entity moves allocate no scratch vector. `collect` appends the colliders for the
/// requested bound into `shapes` (already cleared before each call).
pub fn try_resolve_step_movement_oriented_into<S: std::borrow::Borrow<VoxelShape>, E>(
    movement: Vec3,
    aabb: Aabb,
    max_step: f32,
    on_ground: bool,
    oriented: &[OrientedCollider],
    shapes: &mut Vec<S>,
    collect: impl FnMut(Aabb, &mut Vec<S>) -> Result<(), E>,
) -> Result<Vec3, E> {
    try_resolve_step_movement_impl(
        movement, aabb, max_step, on_ground, oriented, shapes, collect,
    )
}

/// [`try_resolve_step_movement_oriented_into`] over [`MovementCollider`] entries,
/// allowing full-block unit cubes to collide without allocating or cloning a
/// translated [`VoxelShape`].
pub fn try_resolve_step_movement_colliders_into<E>(
    movement: Vec3,
    aabb: Aabb,
    max_step: f32,
    on_ground: bool,
    oriented: &[OrientedCollider],
    colliders: &mut Vec<MovementCollider>,
    collect: impl FnMut(Aabb, &mut Vec<MovementCollider>) -> Result<(), E>,
) -> Result<Vec3, E> {
    try_resolve_step_movement_impl(
        movement, aabb, max_step, on_ground, oriented, colliders, collect,
    )
}

fn try_resolve_step_movement_impl<C: Collider, E>(
    movement: Vec3,
    aabb: Aabb,
    max_step: f32,
    on_ground: bool,
    oriented: &[OrientedCollider],
    shapes: &mut Vec<C>,
    mut collect: impl FnMut(Aabb, &mut Vec<C>) -> Result<(), E>,
) -> Result<Vec3, E> {
    let resolved = if movement.length_squared() == 0.0 {
        movement
    } else {
        shapes.clear();
        collect(aabb.expand_towards(movement), shapes)?;
        resolve_collider_movement(movement, aabb, shapes, oriented)
    };
    let landed = movement.y != resolved.y && movement.y < 0.0;
    if max_step > 0.0
        && (landed || on_ground)
        && (movement.x != resolved.x || movement.z != resolved.z)
    {
        let step_box = if landed {
            aabb.move_by(Vec3::new(0.0, resolved.y, 0.0))
        } else {
            aabb
        };
        let mut query = step_box.expand_towards(Vec3::new(movement.x, max_step as f64, movement.z));
        if !landed {
            query = query.expand_towards(Vec3::new(0.0, -(1.0e-5_f32 as f64), 0.0));
        }
        shapes.clear();
        collect(query, shapes)?;
        let mut heights = StepHeights::take();
        collider_step_heights_into(
            step_box,
            shapes,
            oriented,
            Vec3::new(movement.x, 0.0, movement.z),
            max_step,
            resolved.y as f32,
            &mut heights.0,
        );
        for &height in &heights.0 {
            let candidate = resolve_collider_movement(
                Vec3::new(movement.x, height as f64, movement.z),
                step_box,
                shapes,
                oriented,
            );
            if candidate.horizontal_distance_squared() > resolved.horizontal_distance_squared() {
                return Ok(candidate.subtract(Vec3::new(
                    0.0,
                    aabb.min(Axis::Y) - step_box.min(Axis::Y),
                    0.0,
                )));
            }
        }
    }
    Ok(resolved)
}

/// Resolve vanilla's Y-first, magnitude-dependent horizontal axis ordering.
///
/// The caller must supply vanilla-equivalent block/entity/world-border shapes.
/// This helper does not collect shapes, step up, set grounded flags, modify
/// velocity, or apply inside-block effects.
pub fn resolve_shape_movement(movement: Vec3, aabb: Aabb, shapes: &[&VoxelShape]) -> Vec3 {
    resolve_collider_movement(movement, aabb, shapes, &[])
}
fn resolve_collider_movement<C: Collider>(
    movement: Vec3,
    aabb: Aabb,
    shapes: &[C],
    oriented: &[OrientedCollider],
) -> Vec3 {
    if shapes.is_empty() && oriented.is_empty() {
        return movement;
    }
    let mut result = [0.0; 3];
    for axis in movement.step_order() {
        let amount = movement.component(axis);
        if amount == 0.0 {
            continue;
        }
        let moved = aabb.move_by(Vec3::new(result[0], result[1], result[2]));
        let stopped = VoxelShape::collide_each(shapes, amount, |shape, stopped| {
            shape.collide_axis(axis, moved, stopped)
        });
        result[axis as usize] = oriented.iter().fold(stopped, |left, collider| {
            collider.collide(moved, axis, left)
        });
    }
    Vec3::new(result[0], result[1], result[2])
}

/// Candidate heights from Entity.collectCandidateStepUpHeights, including its
/// float narrowing, signed-zero set identity, current-Y exclusion and sorting.
/// Used by the step-up decision after collecting the appropriate world shapes.
pub fn candidate_step_heights(
    aabb: Aabb,
    shapes: &[&VoxelShape],
    max_step: f32,
    current_y: f32,
) -> Vec<f32> {
    collider_step_heights(aabb, shapes, &[], Vec3::ZERO, max_step, current_y)
}

thread_local! {
    static FOUND: std::cell::RefCell<Vec<f64>> = const { std::cell::RefCell::new(Vec::new()) };
    static STEP_HEIGHTS: std::cell::RefCell<Vec<f32>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

struct StepHeights(Vec<f32>);

impl StepHeights {
    fn take() -> Self {
        Self(STEP_HEIGHTS.with(|list| std::mem::take(&mut *list.borrow_mut())))
    }
}

impl Drop for StepHeights {
    fn drop(&mut self) {
        self.0.clear();
        STEP_HEIGHTS.with(|list| *list.borrow_mut() = std::mem::take(&mut self.0));
    }
}

fn collider_step_heights<C: Collider>(
    aabb: Aabb,
    shapes: &[C],
    oriented: &[OrientedCollider],
    horizontal: Vec3,
    max_step: f32,
    current_y: f32,
) -> Vec<f32> {
    let mut heights = Vec::with_capacity(4);
    collider_step_heights_into(
        aabb,
        shapes,
        oriented,
        horizontal,
        max_step,
        current_y,
        &mut heights,
    );
    heights
}

fn collider_step_heights_into<C: Collider>(
    aabb: Aabb,
    shapes: &[C],
    oriented: &[OrientedCollider],
    horizontal: Vec3,
    max_step: f32,
    current_y: f32,
    heights: &mut Vec<f32>,
) {
    heights.clear();
    if !oriented.is_empty() {
        // Kept between moves: a step attempt on a collider allocates nothing for these.
        let mut found = FOUND.with(|c| std::mem::take(&mut *c.borrow_mut()));
        found.clear();
        for collider in oriented {
            collider.step_heights(aabb, horizontal, f64::from(max_step), &mut found);
        }
        for &height in &found {
            let height = height as f32;
            if height != current_y && !heights.iter().any(|old| old.to_bits() == height.to_bits()) {
                heights.push(height);
            }
        }
        FOUND.with(|c| *c.borrow_mut() = found);
    }
    for shape in shapes {
        shape.for_each_y_coordinate(|coordinate| {
            let height = (coordinate - aabb.min(Axis::Y)) as f32;
            if height < 0.0 || height == current_y {
                return true;
            }
            if height > max_step {
                return false;
            }
            // FloatArraySet uses Float.floatToIntBits, so NaNs compare equal
            // while positive and negative zero remain separate members.
            let height = if height.is_nan() { f32::NAN } else { height };
            if !heights.iter().any(|old| old.to_bits() == height.to_bits()) {
                heights.push(height);
            }
            true
        });
    }
    heights.sort_unstable_by(f32::total_cmp);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::position::BlockPos;
    #[test]
    fn movement_slides_after_a_wall_collision() {
        let wall = VoxelShape::block();
        let b = Aabb::new(Vec3::new(-0.6, 0.0, 0.2), Vec3::new(-0.2, 1.8, 0.8));
        let requested = Vec3::new(1.0, 0.0, 0.1);
        assert_eq!(
            resolve_shape_movement(requested, b, &[&wall]),
            Vec3::new(0.2, 0.0, 0.1)
        );
        assert_eq!(
            resolve_shape_movement(Vec3::new(-0.0, -0.0, -0.0), b, &[]),
            Vec3::new(-0.0, -0.0, -0.0)
        );
        assert_eq!(
            resolve_shape_movement(Vec3::new(-0.0, -0.0, -0.0), b, &[&wall]),
            Vec3::ZERO
        );
    }
    #[test]
    fn step_heights_deduplicate_and_exclude_current_y() {
        let shape = VoxelShape::from_cube([1, 2, 1], &[true, true]).unwrap();
        let b = Aabb::block(BlockPos::default());
        assert_eq!(
            candidate_step_heights(b, &[&shape, &shape], 0.6, 0.0),
            vec![0.5]
        );
        assert_eq!(
            candidate_step_heights(b, &[&shape], 1.0, 0.5),
            vec![0.0, 1.0]
        );
    }

    #[test]
    fn stepping_requeries_and_clears_a_half_block() {
        let ledge = VoxelShape::from_box(Aabb::new(Vec3::ZERO, Vec3::new(1.0, 0.5, 1.0))).unwrap();
        let b = Aabb::new(Vec3::new(-0.6, 0.0, 0.2), Vec3::new(-0.2, 1.8, 0.8));
        let requested = Vec3::new(1.0, 0.0, 0.0);
        let mut queries = Vec::new();
        let result = resolve_step_movement(requested, b, 0.6, true, |query| {
            queries.push(query);
            vec![&ledge]
        });
        assert_eq!(result, Vec3::new(1.0, 0.5, 0.0));
        assert_eq!(queries.len(), 2);
        assert_eq!(queries[0], b.expand_towards(requested));
        assert_eq!(queries[1].min(Axis::Y), -(1.0e-5_f32 as f64));
        assert_eq!(
            resolve_step_movement(requested, b, 0.6, false, |_| vec![&ledge]),
            Vec3::new(0.2, 0.0, 0.0)
        );
    }

    #[test]
    fn squared_length_underflow_skips_collection_and_keeps_signed_zero() {
        let b = Aabb::block(BlockPos::default());
        let requested = Vec3::new(-0.0, 1e-200, -0.0);
        assert_eq!(
            resolve_step_movement(requested, b, 0.6, true, |_| panic!("unexpected query")),
            requested
        );
    }

    #[test]
    fn unit_cube_colliders_match_translated_blocks_for_wall_and_step() {
        let wall = BlockPos::new(1, 0, 0);
        let floor = BlockPos::new(0, -1, 0);
        let moved_wall = VoxelShape::block().moved(Vec3::from_block(wall));
        let moved_floor = VoxelShape::block().moved(Vec3::from_block(floor));
        let b = Aabb::new(Vec3::new(0.2, 0.0, 0.2), Vec3::new(0.8, 1.8, 0.8));
        for (movement, max_step, on_ground) in [
            (Vec3::new(0.8, -0.1, 0.1), 0.6, true),
            (Vec3::new(0.8, -0.1, 0.1), 1.0, true),
            (Vec3::new(0.8, 0.0, -0.2), 1.0, false),
        ] {
            let mut voxel_buf = Vec::new();
            let expected = try_resolve_step_movement_oriented_into(
                movement,
                b,
                max_step,
                on_ground,
                &[],
                &mut voxel_buf,
                |_, out| {
                    out.push(moved_floor.clone());
                    out.push(moved_wall.clone());
                    Ok::<_, std::convert::Infallible>(())
                },
            )
            .unwrap();
            let mut collider_buf = Vec::new();
            let got = try_resolve_step_movement_colliders_into(
                movement,
                b,
                max_step,
                on_ground,
                &[],
                &mut collider_buf,
                |_, out| {
                    out.push(MovementCollider::UnitCube(floor));
                    out.push(MovementCollider::UnitCube(wall));
                    Ok::<_, std::convert::Infallible>(())
                },
            )
            .unwrap();
            assert_eq!(got, expected);
        }
    }
    #[test]
    fn translated_voxel_colliders_match_moved_shapes_for_step_and_wall() {
        let slab = VoxelShape::from_box(Aabb::new(Vec3::ZERO, Vec3::new(1.0, 0.5, 1.0))).unwrap();
        let stair = VoxelShape::from_cube(
            [2, 2, 2],
            &[true, true, false, false, true, true, true, true],
        )
        .unwrap();
        let floor = BlockPos::new(0, -1, 0);
        let ledge = BlockPos::new(1, 0, 0);
        let moved_floor = slab.moved(Vec3::from_block(floor));
        let moved_ledge = stair.moved(Vec3::from_block(ledge));
        let b = Aabb::new(Vec3::new(0.2, -0.5, 0.2), Vec3::new(0.8, 1.3, 0.8));
        for (movement, max_step, on_ground) in [
            (Vec3::new(0.8, -0.1, 0.1), 0.6, true),
            (Vec3::new(0.8, -0.1, 0.1), 1.0, true),
            (Vec3::new(0.8, 0.0, -0.2), 1.0, false),
        ] {
            let mut voxel_buf = Vec::new();
            let expected = try_resolve_step_movement_oriented_into(
                movement,
                b,
                max_step,
                on_ground,
                &[],
                &mut voxel_buf,
                |_, out| {
                    out.push(moved_floor.clone());
                    out.push(moved_ledge.clone());
                    Ok::<_, std::convert::Infallible>(())
                },
            )
            .unwrap();
            let mut collider_buf = Vec::new();
            let got = try_resolve_step_movement_colliders_into(
                movement,
                b,
                max_step,
                on_ground,
                &[],
                &mut collider_buf,
                |_, out| {
                    out.push(MovementCollider::TranslatedVoxel(floor, slab.clone()));
                    out.push(MovementCollider::TranslatedVoxel(ledge, stair.clone()));
                    Ok::<_, std::convert::Infallible>(())
                },
            )
            .unwrap();
            assert_eq!(got, expected);
        }
    }
    #[test]
    fn floor_height_defers_the_lower_lookup_until_empty() {
        let empty = VoxelShape::empty();
        let block = VoxelShape::block();
        assert_eq!(
            block_floor_height(&block, || panic!("unnecessary lower lookup")),
            1.0
        );
        assert_eq!(block_floor_height(&empty, || &block), 0.0);
        assert_eq!(block_floor_height(&empty, || &empty), f64::NEG_INFINITY);
    }
}

#[cfg(test)]
mod fallible_tests {
    use super::*;
    #[test]
    fn owned_collision_queries_stop_at_first_failure() {
        let bounds = Aabb::new(Vec3::new(-0.6, 0.0, 0.2), Vec3::new(-0.2, 1.8, 0.8));
        let ledge = VoxelShape::from_box(Aabb::new(Vec3::ZERO, Vec3::new(1.0, 0.5, 1.0))).unwrap();
        for fail in [0, 1] {
            let mut queries = 0;
            let result =
                try_resolve_step_movement(Vec3::new(1.0, 0.0, 0.0), bounds, 0.6, true, |_| {
                    let call = queries;
                    queries += 1;
                    if call == fail {
                        Err(call)
                    } else {
                        Ok(vec![ledge.clone()])
                    }
                });
            assert_eq!(result, Err(fail));
            assert_eq!(queries, fail + 1);
        }
        let result = try_resolve_step_movement(
            Vec3::new(-0.0, -0.0, -0.0),
            bounds,
            0.6,
            true,
            |_| -> Result<Vec<VoxelShape>, ()> {
                panic!("zero movement must skip shape collection")
            },
        )
        .unwrap();
        assert_eq!(
            [result.x.to_bits(), result.y.to_bits(), result.z.to_bits()],
            [(-0.0f64).to_bits(); 3]
        );
    }
}

#[cfg(test)]
mod oriented_tests {
    use super::*;
    use crate::geometry::oriented::{ColliderBoxes, Frame};

    fn resolve(
        movement: Vec3,
        mover: Aabb,
        on_ground: bool,
        oriented: &[OrientedCollider],
    ) -> Vec3 {
        resolve_oriented(movement, mover, 0.6, on_ground, oriented)
    }

    fn resolve_oriented(
        movement: Vec3,
        mover: Aabb,
        max_step: f32,
        on_ground: bool,
        oriented: &[OrientedCollider],
    ) -> Vec3 {
        try_resolve_step_movement_oriented(movement, mover, max_step, on_ground, oriented, |_| {
            Ok::<Vec<VoxelShape>, std::convert::Infallible>(Vec::new())
        })
        .unwrap()
    }

    fn deck(yaw_degrees: f64, pitch_degrees: f64) -> (ColliderBoxes, Frame) {
        let boxes = ColliderBoxes::new(vec![Aabb::new(
            Vec3::new(-1.5, -0.5, -10.0),
            Vec3::new(1.5, 0.0, 10.0),
        )]);
        let (hy, hx) = (
            yaw_degrees.to_radians() / 2.0,
            pitch_degrees.to_radians() / 2.0,
        );
        // yaw about y after pitch about x: q = qy * qx.
        let q = [
            hy.cos() * hx.sin(),
            hy.sin() * hx.cos(),
            -hy.sin() * hx.sin(),
            hy.cos() * hx.cos(),
        ];
        (boxes, Frame::from_quaternion(Vec3::new(0.0, 64.0, 0.0), q))
    }

    /// Walking along a turned deck, the box is held on its top and slides along it, and a
    /// movement into its side is stopped.
    #[test]
    fn a_walker_stands_on_a_turned_deck_and_is_stopped_by_its_side() {
        let (boxes, frame) = deck(30.0, 0.0);
        let collider = OrientedCollider::new(frame, std::sync::Arc::new(boxes));
        let stand = frame.to_world(Vec3::new(0.0, 0.0, 2.0));
        let walker = Aabb::new(
            Vec3::new(stand.x - 0.3, stand.y, stand.z - 0.3),
            Vec3::new(stand.x + 0.3, stand.y + 1.8, stand.z + 0.3),
        );
        let step = Vec3::new(0.1, -0.08, 0.1);
        let got = resolve(step, walker, true, std::slice::from_ref(&collider));
        assert_eq!((got.x, got.z), (0.1, 0.1));
        assert_eq!(got.y, 0.0, "held on the top");
        // Outside the deck's side, walking toward it stops at its face.
        let out = frame.to_world(Vec3::new(-3.0, 0.0, 2.0));
        let outside = Aabb::new(
            Vec3::new(out.x - 0.3, out.y - 0.3, out.z - 0.3),
            Vec3::new(out.x + 0.3, out.y + 1.5, out.z + 0.3),
        );
        let toward = frame
            .to_world(Vec3::new(1.0, 0.0, 0.0))
            .subtract(frame.origin);
        let moved = resolve(
            toward.scale(3.0),
            outside,
            false,
            std::slice::from_ref(&collider),
        );
        assert!(moved.length() < 3.0 * toward.length());
    }

    /// Walking up a pitched deck is a sequence of small steps: the step-up candidates follow
    /// the tilted top.
    #[test]
    fn a_walker_climbs_a_pitched_deck() {
        let (boxes, frame) = deck(0.0, 15.0);
        let collider = OrientedCollider::new(frame, std::sync::Arc::new(boxes));
        // Start on the surface at local z = 4, the box's bottom on the highest point of the
        // surface under its footprint (its uphill edge), then walk uphill 0.2 per tick.
        let tan = 15.0_f64.to_radians().tan();
        let mut at = frame.to_world(Vec3::new(0.0, 0.0, 4.0));
        let high = 64.0 - (at.z - 0.3) * tan;
        let mut walker = Aabb::new(
            Vec3::new(at.x - 0.3, high, at.z - 0.3),
            Vec3::new(at.x + 0.3, high + 1.8, at.z + 0.3),
        );
        for _ in 0..10 {
            let got = resolve(
                Vec3::new(0.0, -0.08, -0.2),
                walker,
                true,
                std::slice::from_ref(&collider),
            );
            assert!((got.z + 0.2).abs() < 1.0e-6, "blocked: {got:?}");
            walker = walker.move_by(got);
            at = at.add_vector(got);
        }
        let surface = 64.0 - (at.z - 0.3) * tan;
        assert!(
            (walker.min(Axis::Y) - surface).abs() < 1.0e-6,
            "{} vs {surface}",
            walker.min(Axis::Y)
        );
    }

    /// A walker steps up a 0.5 ledge as vanilla's step-up does, with no collider in the world.
    #[test]
    fn no_collider_leaves_the_decision_unchanged() {
        let ledge = VoxelShape::from_box(Aabb::new(Vec3::ZERO, Vec3::new(1.0, 0.5, 1.0))).unwrap();
        let b = Aabb::new(Vec3::new(-0.6, 0.0, 0.2), Vec3::new(-0.2, 1.8, 0.8));
        let requested = Vec3::new(1.0, 0.0, 0.0);
        let expected = Vec3::new(1.0, 0.5, 0.0);
        let plain = try_resolve_step_movement(requested, b, 0.6, true, |_| {
            Ok::<_, std::convert::Infallible>(vec![&ledge])
        })
        .unwrap();
        assert_eq!(plain, expected);
        let with = try_resolve_step_movement_oriented(requested, b, 0.6, true, &[], |_| {
            Ok::<_, std::convert::Infallible>(vec![&ledge])
        })
        .unwrap();
        assert_eq!(with, expected);
    }
}
