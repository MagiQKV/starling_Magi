//! Vanilla `net.minecraft.util.Mth` helpers and trig tables, re-exported from `sunrise_core::mth`.

pub use sunrise_core::mth::{
    DEG_TO_RAD, RAD_TO_DEG, approach, approach_degrees, atan2, ceil, ceil_f32, cos,
    degrees_difference, degrees_difference_abs, floor, floor_f32, positive_modulo_f32,
    positive_modulo_f64, rot_lerp_f32, rot_lerp_f64, rotate_if_necessary, sin, wrap_degrees_f32,
    wrap_degrees_f64, wrap_degrees_i32,
};
