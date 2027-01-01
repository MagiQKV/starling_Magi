use crate::block::types::BlockHit;
use sunrise_core::geometry::{Aabb, ShapeError, Vec3, VoxelShape as CoreVoxelShape};
use sunrise_core::position::BlockPos;

pub use sunrise_core::geometry::{ShapeOp, ShapeRotation};

// no wire: block collision queries lend immutable geometry in-process.
/// An immutable voxel shape. Cloning retains the geometry without copying its boxes.
// exhaustive: the field is private; shapes are built only through the constructors.
#[derive(Clone, Debug)]
pub struct VoxelShape(CoreVoxelShape);

// no wire: construction failures are returned directly to the caller in-process.
/// Why a [`VoxelShape`] could not be built or combined.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum VoxelShapeError {
    /// A coordinate is not finite, or a minimum exceeds its corresponding maximum.
    InvalidBounds,
    /// The result cannot be represented by a voxel grid.
    Unrepresentable,
    /// The operation fills cells that lie in neither shape (`ShapeOp::from_truth_table`).
    UnboundedVolume,
}

impl std::fmt::Display for VoxelShapeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::InvalidBounds => "voxel shape boxes must have finite, ordered bounds",
            Self::Unrepresentable => "voxel shape result cannot be represented",
            Self::UnboundedVolume => "the operation fills cells outside both shapes",
        })
    }
}

impl std::error::Error for VoxelShapeError {}

/// The engine reports why a grid operation failed; a mod gets the part it can act on.
fn shape_error(error: ShapeError) -> VoxelShapeError {
    match error {
        ShapeError::UnboundedBoolean => VoxelShapeError::UnboundedVolume,
        ShapeError::InvalidCoordinates
        | ShapeError::InvalidOccupancy
        | ShapeError::InvalidBounds
        | ShapeError::TooLarge => VoxelShapeError::Unrepresentable,
    }
}

impl VoxelShape {
    /// A shape with no occupied volume (`Shapes.empty`).
    pub fn empty() -> Self {
        Self(CoreVoxelShape::empty())
    }

    /// Build the union of `[min_x, min_y, min_z, max_x, max_y, max_z]` boxes, as
    /// `Shapes.or` combines `Shapes.box` results. Bounds must be finite and ordered.
    /// Valid boxes too thin to occupy a voxel under `Shapes.create` contribute no volume.
    pub fn try_from_boxes(boxes: &[[f64; 6]]) -> Result<Self, VoxelShapeError> {
        let mut shape = CoreVoxelShape::empty();
        for bounds in boxes {
            let &[x0, y0, z0, x1, y1, z1] = bounds;
            if !bounds.iter().all(|v| v.is_finite()) || x0 > x1 || y0 > y1 || z0 > z1 {
                return Err(VoxelShapeError::InvalidBounds);
            }
            let bounds = Aabb::new(Vec3::new(x0, y0, z0), Vec3::new(x1, y1, z1));
            shape = CoreVoxelShape::from_box(bounds)
                .and_then(|part| shape.join(&part, ShapeOp::OR))
                .map_err(|_| VoxelShapeError::Unrepresentable)?;
        }
        Ok(Self(shape))
    }

    /// `Shapes.join`: combine with `other` via `op` and run [`optimize`](Self::optimize); build state shapes on declaration or state change, never per query.
    pub fn join(&self, other: &VoxelShape, op: ShapeOp) -> Result<Self, VoxelShapeError> {
        self.0.join(&other.0, op).map(Self).map_err(shape_error)
    }

    /// `Shapes::joinUnoptimized`: combine with `other` via `op` on the merged grid without [`optimize`](Self::optimize)'s thin-box pruning and 1/8-cube quantization.
    pub fn join_unoptimized(
        &self,
        other: &VoxelShape,
        op: ShapeOp,
    ) -> Result<Self, VoxelShapeError> {
        self.0
            .join_unoptimized(&other.0, op)
            .map(Self)
            .map_err(shape_error)
    }

    /// `VoxelShape::optimize`: rebuild from greedy boxes via `Shapes.create`, dropping boxes thinner than `1e-7` and snapping near-1/8 unit-cube bounds.
    pub fn optimize(&self) -> Result<Self, VoxelShapeError> {
        self.0.optimized().map(Self).map_err(shape_error)
    }

    /// `Shapes::rotate`: turn about the block centre `(0.5, 0.5, 0.5)` by a [`ShapeRotation`] (vanilla's `OctahedralGroup`).
    pub fn rotate(&self, rotation: ShapeRotation) -> Self {
        Self(self.0.rotated(rotation))
    }

    /// `VoxelShape.clip`: world-space segment hit against this block-local shape at `block`; inside hits probe and return `from + (to - from) * 0.001`, and non-finite endpoints follow vanilla's arithmetic.
    pub fn clip(&self, from: [f64; 3], to: [f64; 3], block: [i32; 3]) -> Option<BlockHit> {
        let hit = self.0.clip(
            Vec3::new(from[0], from[1], from[2]),
            Vec3::new(to[0], to[1], to[2]),
            BlockPos::new(block[0], block[1], block[2]),
        )?;
        Some(BlockHit::new(
            hit.location.components(),
            hit.direction.normal(),
            hit.inside,
        ))
    }

    /// Whether this shape has no occupied volume.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Iterate over the shape's occupied boxes as `[min_x, min_y, min_z, max_x, max_y, max_z]`.
    /// This borrows the shape without allocating. The union may merge or split input boxes.
    /// Boxes are in the shape's coordinate space (world space for block collision visits).
    pub fn boxes(&self) -> impl ExactSizeIterator<Item = [f64; 6]> + '_ {
        self.0.boxes().iter().map(|bounds| {
            let lo = bounds.min_position();
            let hi = bounds.max_position();
            [lo.x, lo.y, lo.z, hi.x, hi.y, hi.z]
        })
    }
}

pub(crate) mod __private {
    use super::{CoreVoxelShape, VoxelShape};

    /// Wrap engine geometry without rebuilding its grid.
    pub fn voxel_shape_from_core(shape: CoreVoxelShape) -> VoxelShape {
        VoxelShape(shape)
    }

    /// Take the engine geometry without rebuilding its grid.
    pub fn voxel_shape_into_core(shape: VoxelShape) -> CoreVoxelShape {
        shape.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sunrise_core::geometry::Axis;

    fn boxes_of(shape: &VoxelShape) -> Vec<[f64; 6]> {
        let mut boxes: Vec<_> = shape.boxes().collect();
        boxes.sort_by(|a, b| a.partial_cmp(b).unwrap());
        boxes
    }

    #[test]
    fn compound_voxel_shape_validates_geometry_not_box_count() {
        let mut input: Vec<_> = (0..65)
            .rev()
            .map(|i| {
                let x = f64::from(2 * i);
                [x, 0.25, -2.0, x + 1.0, 0.75, -1.0]
            })
            .collect();
        let shape = VoxelShape::try_from_boxes(&input).unwrap();
        assert!(!shape.is_empty());
        let mut actual: Vec<_> = shape.boxes().collect();
        actual.sort_by(|a, b| a[0].total_cmp(&b[0]));
        assert_eq!(actual.len(), 65);
        assert_eq!(actual.first(), Some(&[0.0, 0.25, -2.0, 1.0, 0.75, -1.0]));
        assert_eq!(actual.last(), Some(&[128.0, 0.25, -2.0, 129.0, 0.75, -1.0]));
        for (i, bounds) in (0..65).zip(actual) {
            let x = f64::from(i) * 2.0;
            assert_eq!(bounds, [x, 0.25, -2.0, x + 1.0, 0.75, -1.0]);
        }
        input[0][0] = f64::INFINITY;
        assert!(matches!(
            VoxelShape::try_from_boxes(&input),
            Err(VoxelShapeError::InvalidBounds)
        ));
        assert!(matches!(
            VoxelShape::try_from_boxes(&[[0.0, 1.0, 0.0, 1.0, 0.0, 1.0]]),
            Err(VoxelShapeError::InvalidBounds)
        ));
    }

    /// Whether `at` lies inside the shape by probing a quarter-block segment from `at`.
    fn holds(shape: &VoxelShape, at: [f64; 3]) -> bool {
        shape
            .clip(at, [at[0] + 0.25, at[1], at[2]], [0, 0, 0])
            .is_some_and(|hit| hit.inside)
    }

    #[test]
    fn join_keeps_the_cells_its_operation_names() {
        let block = VoxelShape::try_from_boxes(&[[0.0, 0.0, 0.0, 1.0, 1.0, 1.0]]).unwrap();
        let half = VoxelShape::try_from_boxes(&[[0.5, 0.0, 0.0, 1.0, 1.0, 1.0]]).unwrap();
        let left = [0.25, 0.5, 0.5];
        let right = [0.75, 0.5, 0.5];
        // The block minus its right half keeps only the left one regardless of argument order.
        for left_only in [
            block.join(&half, ShapeOp::ONLY_FIRST).unwrap(),
            half.join(&block, ShapeOp::ONLY_SECOND).unwrap(),
        ] {
            assert!(holds(&left_only, left));
            assert!(!holds(&left_only, right));
        }
        // The intersection keeps only the right half, and so does unioning onto nothing.
        for shared in [
            half.join(&block, ShapeOp::AND).unwrap(),
            VoxelShape::empty().join(&half, ShapeOp::OR).unwrap(),
        ] {
            assert!(!holds(&shared, left));
            assert!(holds(&shared, right));
        }
        // Exactly one of two abutting halves, then the whole block.
        let two = VoxelShape::try_from_boxes(&[[0.0, 0.0, 0.0, 0.5, 1.0, 1.0]]).unwrap();
        let exclusive = two.join(&half, ShapeOp::XOR).unwrap();
        assert!(holds(&exclusive, left));
        assert!(holds(&exclusive, right));
        let whole = two.join(&half, ShapeOp::OR).unwrap();
        assert!(holds(&whole, left) && holds(&whole, right));
        let outside = whole
            .clip([2.0, 0.5, 0.5], [0.0, 0.5, 0.5], [0, 0, 0])
            .expect("the union reaches x = 1");
        assert_eq!(outside.point, [1.0, 0.5, 0.5]);
        // A batch joins unoptimized and optimizes once: both halves, then only x >= 0.25.
        let carve = VoxelShape::try_from_boxes(&[[0.25, 0.0, 0.0, 1.0, 1.0, 1.0]]).unwrap();
        let batch = two
            .join_unoptimized(&half, ShapeOp::OR)
            .unwrap()
            .join_unoptimized(&carve, ShapeOp::AND)
            .unwrap()
            .optimize()
            .unwrap();
        assert!(holds(&batch, [0.5, 0.5, 0.5]));
        assert!(holds(&batch, [0.75, 0.5, 0.75]));
        assert!(!holds(&batch, [0.1, 0.5, 0.5]));
        assert_eq!(
            block.join(&half, ShapeOp::from_truth_table(1)).unwrap_err(),
            VoxelShapeError::UnboundedVolume
        );
    }

    #[test]
    fn rotate_turns_the_box_about_the_block_centre() {
        let corner = VoxelShape::try_from_boxes(&[[0.0, 0.0, 0.0, 0.5, 0.5, 0.5]]).unwrap();
        // New x is -z, y is y, z is x: a quarter turn that carries the corner to +x.
        let rotation = ShapeRotation::try_new([Axis::Z, Axis::Y, Axis::X], [true, false, false])
            .expect("a permutation");
        assert_eq!(
            boxes_of(&corner.rotate(rotation)),
            [[0.5, 0.0, 0.0, 1.0, 0.5, 0.5]]
        );
        assert_eq!(
            boxes_of(&corner.rotate(ShapeRotation::IDENTITY)),
            [[0.0, 0.0, 0.0, 0.5, 0.5, 0.5]]
        );
        let edge = VoxelShape::try_from_boxes(&[[
            -9007199254740992.0,
            0.0,
            0.0,
            -9007199254740991.0,
            1.0,
            1.0,
        ]])
        .unwrap();
        let flip_x = ShapeRotation::try_new([Axis::X, Axis::Y, Axis::Z], [true, false, false])
            .expect("a permutation");
        let flipped = edge.rotate(flip_x);
        assert_eq!(
            boxes_of(&flipped),
            [[9007199254740992.0, 0.0, 0.0, 9007199254740992.0, 1.0, 1.0]]
        );
        assert!(flipped.optimize().unwrap().is_empty());
    }

    #[test]
    fn clip_reports_where_the_segment_enters_the_shape() {
        let block = VoxelShape::try_from_boxes(&[[0.0, 0.0, 0.0, 1.0, 1.0, 1.0]]).unwrap();
        let hit = block
            .clip([1.5, 0.5, 0.5], [0.5, 0.5, 0.5], [0, 0, 0])
            .expect("the segment crosses the block");
        assert_eq!(hit.point, [1.0, 0.5, 0.5]);
        assert_eq!(hit.face, [1, 0, 0]);
        assert!(!hit.inside);
        let inside = block
            .clip([0.25, 0.25, 0.25], [1.5, 0.25, 0.25], [0, 0, 0])
            .expect("the segment starts inside");
        assert_eq!(inside.point, [0.25125, 0.25, 0.25]);
        assert_eq!(inside.face, [-1, 0, 0]);
        assert!(inside.inside);
        assert_eq!(
            block.clip([2.5, 0.5, 0.5], [2.0, 0.5, 0.5], [0, 0, 0]),
            None
        );
    }
}
