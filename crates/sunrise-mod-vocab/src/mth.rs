//! Vanilla `Mth` table-driven trigonometry, re-exported from `sunrise_core::geometry::trig`.
//!
//! `sin` and `cos` index vanilla's 65,536-entry float sine table built with
//! [`crate::java_math::sin`]; `atan2` uses vanilla's 257-entry `ASIN_TAB`/`COS_TAB` table.
pub use sunrise_core::geometry::trig::{DEG_TO_RAD, RAD_TO_DEG, atan2, cos, sin};
