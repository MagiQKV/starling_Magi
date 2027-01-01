use super::{VoxelShape, volume};
use crate::geometry::Axis;

/// Where `Shapes.rotate` turns a shape: the block's centre, vanilla's `Shapes.BLOCK_CENTER`.
const BLOCK_CENTER: f64 = 0.5;

/// One of the 48 unit-cube symmetries (`OctahedralGroup`): source `axes` and per-axis `flips`, keeping the cell count unchanged.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShapeRotation {
    axes: [Axis; 3],
    flips: [bool; 3],
}

impl ShapeRotation {
    /// The rotation that changes nothing (`OctahedralGroup.IDENTITY`).
    pub const IDENTITY: Self = Self {
        axes: [Axis::X, Axis::Y, Axis::Z],
        flips: [false; 3],
    };

    /// Rotation taking new axis `i` from `axes[i]`, reversed where `flips[i]`; `None` unless `axes` is a permutation.
    pub fn try_new(axes: [Axis; 3], flips: [bool; 3]) -> Option<Self> {
        let mut seen = [false; 3];
        for axis in axes {
            seen[axis as usize] = true;
        }
        seen.iter()
            .all(|found| *found)
            .then_some(Self { axes, flips })
    }

    /// The source axis each new axis is taken from (`SymmetricGroup3.permuteVector`'s order).
    pub const fn axes(self) -> [Axis; 3] {
        self.axes
    }

    /// Whether each new axis is reversed.
    pub const fn flips(self) -> [bool; 3] {
        self.flips
    }

    fn is_identity(self) -> bool {
        self == Self::IDENTITY
    }
}

impl VoxelShape {
    /// `Shapes.rotate(shape, rotation)`: turn about `(0.5, 0.5, 0.5)`, keeping cube metadata and non-decreasing coordinates.
    pub fn rotated(&self, rotation: ShapeRotation) -> Self {
        if rotation.is_identity() {
            return self.clone();
        }
        if self.is_empty() {
            return Self::empty();
        }
        let sizes = std::array::from_fn(|i| self.sizes[rotation.axes[i] as usize]);
        let count = volume(sizes).expect("a rotation keeps the cell count");
        let mut occupied = vec![false; count];
        for x in 0..self.sizes[0] {
            for y in 0..self.sizes[1] {
                for z in 0..self.sizes[2] {
                    if !self.is_full(x as i32, y as i32, z as i32) {
                        continue;
                    }
                    let source = [x, y, z];
                    let target: [usize; 3] = std::array::from_fn(|i| {
                        let value = source[rotation.axes[i] as usize];
                        if rotation.flips[i] {
                            sizes[i] - 1 - value
                        } else {
                            value
                        }
                    });
                    occupied[(target[0] * sizes[1] + target[1]) * sizes[2] + target[2]] = true;
                }
            }
        }
        // Shapes.rotate returns a CubeVoxelShape for a cube, and an array shape otherwise.
        if self.cube {
            return Self::from_cube(sizes, &occupied).expect("a rotated cube keeps its grid");
        }
        let coords = std::array::from_fn(|i| {
            let source = &self.coords[rotation.axes[i] as usize];
            if rotation.flips[i] {
                source
                    .iter()
                    .rev()
                    .map(|value| -(value - BLOCK_CENTER) + BLOCK_CENTER)
                    .collect::<Vec<f64>>()
            } else {
                source.to_vec()
            }
        });
        let coordinate_cubes = std::array::from_fn(|i| {
            !rotation.flips[i] && self.coordinate_cubes[rotation.axes[i] as usize]
        });
        Self::from_mixed_grid(coords, &occupied, coordinate_cubes)
            .expect("a rotation keeps a valid grid")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::{Aabb, Vec3};

    fn rotation(axes: [Axis; 3], flips: [bool; 3]) -> ShapeRotation {
        ShapeRotation::try_new(axes, flips).expect("a permutation")
    }

    #[test]
    fn a_turned_cube_cell_lands_where_the_axes_say() {
        // The one full cell of a 2x2x2 grid is the corner box [0, 0, 0, 0.5, 0.5, 0.5].
        let mut cells = [false; 8];
        cells[0] = true;
        let corner = VoxelShape::from_cube([2, 2, 2], &cells).unwrap();
        // New x is -z, y is y, z is x: a quarter turn that sends that corner to +x.
        let turned = corner.rotated(rotation([Axis::Z, Axis::Y, Axis::X], [true, false, false]));
        assert_eq!(
            turned.boxes(),
            &[Aabb::new(
                Vec3::new(0.5, 0.0, 0.0),
                Vec3::new(1.0, 0.5, 0.5)
            )]
        );
        assert!(turned.is_cube(), "a cube stays a cube");
        // A four-turn is the original shape again.
        let once = rotation([Axis::Z, Axis::Y, Axis::X], [true, false, false]);
        let full = corner
            .rotated(once)
            .rotated(once)
            .rotated(once)
            .rotated(once);
        assert_eq!(full.boxes(), corner.boxes());
    }

    #[test]
    fn a_flipped_axis_reverses_its_coordinates_about_the_centre() {
        let coords = [vec![0.0, 0.25, 1.0], vec![0.0, 0.5], vec![0.0, 1.0]];
        // Only the [0.25, 1] cell is full, so a flip about the centre sends it to [0, 0.75].
        let shape = VoxelShape::from_grid(coords, &[false, true]).unwrap();
        let turned = shape.rotated(rotation([Axis::X, Axis::Y, Axis::Z], [true, false, false]));
        assert_eq!(turned.coordinates(Axis::X), &[0.0, 0.75, 1.0][..]);
        assert_eq!(turned.coordinates(Axis::Y), &[0.0, 0.5][..]);
        assert_eq!(
            turned.boxes(),
            &[Aabb::new(
                Vec3::new(0.0, 0.0, 0.0),
                Vec3::new(0.75, 0.5, 1.0)
            )]
        );
        assert!(
            VoxelShape::empty()
                .rotated(rotation([Axis::X, Axis::Z, Axis::Y], [false; 3]))
                .is_empty()
        );
        assert!(ShapeRotation::try_new([Axis::X, Axis::X, Axis::Z], [false; 3]).is_none());
    }

    #[test]
    fn flipping_large_bounds_that_round_to_a_tie_keeps_vanilla_coords() {
        let box_shape = VoxelShape::from_box(Aabb::new(
            Vec3::new(-9007199254740992.0, 0.0, 0.0),
            Vec3::new(-9007199254740991.0, 1.0, 1.0),
        ))
        .unwrap();
        let turned = box_shape.rotated(rotation([Axis::X, Axis::Y, Axis::Z], [true, false, false]));
        assert_eq!(
            turned.coordinates(Axis::X),
            &[9007199254740992.0, 9007199254740992.0][..]
        );
        assert_eq!(
            turned.boxes(),
            &[Aabb::new(
                Vec3::new(9007199254740992.0, 0.0, 0.0),
                Vec3::new(9007199254740992.0, 1.0, 1.0),
            )]
        );
        assert!(turned.optimized().unwrap().is_empty());
        assert!(
            turned
                .join_unoptimized(&VoxelShape::block(), super::super::ShapeOp::OR)
                .is_ok()
        );
    }
}
