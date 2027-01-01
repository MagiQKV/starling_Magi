pub use crate::block::voxel_shape::{ShapeOp, ShapeRotation, VoxelShape, VoxelShapeError};
pub use sunrise_core::geometry::Axis;

pub mod __private {
    pub use crate::block::voxel_shape::__private::{voxel_shape_from_core, voxel_shape_into_core};
}
