//! Vanilla `net.minecraft.util.Mth` algorithms and trig re-exports.

pub use crate::geometry::trig::{DEG_TO_RAD, RAD_TO_DEG, atan2, cos, sin};
use crate::random::{InvalidBound, RandomSource};

/// Asserts that two `f32` values have identical IEEE 754 bit patterns.
#[macro_export]
macro_rules! assert_f32_bits {
    ($actual:expr, $expected:expr $(,)?) => {{
        let actual: f32 = $actual;
        let expected: f32 = $expected;
        ::core::assert_eq!(
            actual.to_bits(),
            expected.to_bits(),
            "f32 bit mismatch: actual={actual:?} ({:#010x}), expected={expected:?} ({:#010x})",
            actual.to_bits(),
            expected.to_bits()
        );
    }};
    ($actual:expr, $expected:expr, $($arg:tt)+) => {{
        let actual: f32 = $actual;
        let expected: f32 = $expected;
        ::core::assert_eq!(
            actual.to_bits(),
            expected.to_bits(),
            "f32 bit mismatch ({}): actual={actual:?} ({:#010x}), expected={expected:?} ({:#010x})",
            ::core::format_args!($($arg)+),
            actual.to_bits(),
            expected.to_bits()
        );
    }};
}

/// `Mth.floor(double)` (`Mth.java:66`): `(int) Math.floor(v)` with Java saturating cast (`NaN -> 0`).
#[inline]
pub fn floor(v: f64) -> i32 {
    let truncated = v as i32;
    if v < f64::from(truncated) {
        truncated.saturating_sub(1)
    } else {
        truncated
    }
}

/// `Mth.floor(float)` (`Mth.java:62`): `(int) Math.floor(v)` with Java saturating cast (`NaN -> 0`).
#[inline]
pub fn floor_f32(v: f32) -> i32 {
    let truncated = v as i32;
    if v < truncated as f32 {
        truncated.saturating_sub(1)
    } else {
        truncated
    }
}

/// `Mth.ceil(double)` (`Mth.java:86`): `(int) Math.ceil(v)` with Java saturating cast (`NaN -> 0`).
#[inline]
pub fn ceil(v: f64) -> i32 {
    let truncated = v as i32;
    if v > f64::from(truncated) {
        truncated.saturating_add(1)
    } else {
        truncated
    }
}

/// `Mth.ceil(float)` (`Mth.java:82`): `(int) Math.ceil(v)` with Java saturating cast (`NaN -> 0`).
#[inline]
pub fn ceil_f32(v: f32) -> i32 {
    let truncated = v as i32;
    if v > truncated as f32 {
        truncated.saturating_add(1)
    } else {
        truncated
    }
}

/// `Mth.wrapDegrees(float)` (`Mth.java:216`): wraps into `[-180, 180)`.
#[inline]
pub fn wrap_degrees_f32(angle: f32) -> f32 {
    let mut normalized = angle % 360.0;
    if normalized >= 180.0 {
        normalized -= 360.0;
    }
    if normalized < -180.0 {
        normalized += 360.0;
    }
    normalized
}

/// `Mth.wrapDegrees(double)` (`Mth.java:229`): wraps into `[-180, 180)`.
#[inline]
pub fn wrap_degrees_f64(angle: f64) -> f64 {
    let mut normalized = angle % 360.0;
    if normalized >= 180.0 {
        normalized -= 360.0;
    }
    if normalized < -180.0 {
        normalized += 360.0;
    }
    normalized
}

/// `Mth.wrapDegrees(int)` (`Mth.java:190`): wraps into `[-180, 180)`.
#[inline]
pub fn wrap_degrees_i32(angle: i32) -> i32 {
    let mut normalized = angle % 360;
    if normalized >= 180 {
        normalized -= 360;
    }
    if normalized < -180 {
        normalized += 360;
    }
    normalized
}

/// `Mth.degreesDifference(float, float)` (`Mth.java:255`).
#[inline]
pub fn degrees_difference(from_angle: f32, to_angle: f32) -> f32 {
    wrap_degrees_f32(to_angle - from_angle)
}

/// `Mth.degreesDifferenceAbs(float, float)` (`Mth.java:259`).
#[inline]
pub fn degrees_difference_abs(angle_a: f32, angle_b: f32) -> f32 {
    degrees_difference(angle_a, angle_b).abs()
}

/// `Mth.rotLerp(float, float, float)` (`Mth.java:628`).
#[inline]
pub fn rot_lerp_f32(a: f32, from: f32, to: f32) -> f32 {
    from + a * wrap_degrees_f32(to - from)
}

/// `Mth.rotLerp(double, double, double)` (`Mth.java:632`).
#[inline]
pub fn rot_lerp_f64(a: f64, from: f64, to: f64) -> f64 {
    from + a * wrap_degrees_f64(to - from)
}

#[inline]
fn clamp_f32(value: f32, min: f32, max: f32) -> f32 {
    if value < min {
        min
    } else {
        crate::jmath::min_f32(value, max)
    }
}

/// `Mth.approach(float, float, float)` (`Mth.java:269`).
#[inline]
pub fn approach(current: f32, target: f32, increment: f32) -> f32 {
    let increment = increment.abs();
    if current < target {
        clamp_f32(current + increment, current, target)
    } else {
        clamp_f32(current - increment, target, current)
    }
}

/// `Mth.approachDegrees(float, float, float)` (`Mth.java:274`).
#[inline]
pub fn approach_degrees(current: f32, target: f32, increment: f32) -> f32 {
    let difference = degrees_difference(current, target);
    approach(current, current + difference, increment)
}

/// `Mth.rotateIfNecessary(float, float, float)` (`Mth.java:263`).
#[inline]
pub fn rotate_if_necessary(base_angle: f32, target_angle: f32, max_angle_diff: f32) -> f32 {
    let delta_angle = degrees_difference(base_angle, target_angle);
    let delta_angle_clamped = clamp_f32(delta_angle, -max_angle_diff, max_angle_diff);
    target_angle - delta_angle_clamped
}

/// `Mth.positiveModulo(float, float)` (`Mth.java:170`).
#[inline]
pub fn positive_modulo_f32(input: f32, modulus: f32) -> f32 {
    ((input % modulus) + modulus) % modulus
}

/// `Mth.positiveModulo(double, double)` (`Mth.java:174`).
#[inline]
pub fn positive_modulo_f64(input: f64, modulus: f64) -> f64 {
    ((input % modulus) + modulus) % modulus
}

/// `Mth.nextInt(RandomSource, int, int)` (`Mth.java:146`): returns `Ok(min)` without drawing when `min >= max`.
#[inline]
pub fn next_int_between(
    random: &mut impl RandomSource,
    min: i32,
    max: i32,
) -> Result<i32, InvalidBound> {
    if min >= max {
        return Ok(min);
    }
    random
        .next_int_bound(max.wrapping_sub(min).wrapping_add(1))
        .map(|v| v.wrapping_add(min))
}

/// `Mth.createInsecureUUID(RandomSource)` (`Mth.java:338`): version-4 variant-2 UUID as four big-endian ints.
#[inline]
pub fn create_insecure_uuid(random: &mut impl RandomSource) -> [i32; 4] {
    let most = (random.next_long() & -61441) | 16384;
    let least = (random.next_long() & 4_611_686_018_427_387_903) | i64::MIN;
    [
        (most >> 32) as i32,
        most as i32,
        (least >> 32) as i32,
        least as i32,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::random::LegacyRandom;

    #[test]
    fn past_the_int_range_saturates_and_nan_is_zero() {
        assert_eq!(
            (floor(-0.5), ceil(-0.5), floor(2.0), ceil(2.0)),
            (-1, 0, 2, 2)
        );
        assert_eq!((floor_f32(-0.5), ceil_f32(0.25)), (-1, 1));
        for (value, expected) in [(0.0_f32, 0), (-0.0_f32, 0), (2.0_f32, 2)] {
            assert_eq!((floor_f32(value), ceil_f32(value)), (expected, expected));
        }
        assert_eq!((floor(-3e9), ceil(-3e9)), (i32::MIN, i32::MIN));
        assert_eq!((floor(3e9), ceil(3e9)), (i32::MAX, i32::MAX));
        assert_eq!(floor(f64::from(i32::MIN) - 0.5), i32::MIN);
        assert_eq!(ceil(f64::from(i32::MAX) + 0.5), i32::MAX);
        assert_eq!((floor_f32(-3e9), ceil_f32(3e9)), (i32::MIN, i32::MAX));
        assert_eq!(
            (floor_f32(f32::NEG_INFINITY), ceil_f32(f32::INFINITY)),
            (i32::MIN, i32::MAX)
        );
        assert_eq!((floor(f64::NAN), ceil_f32(f32::NAN)), (0, 0));
    }

    #[test]
    fn wrap_degrees_matches_vanilla_edges_and_nan() {
        assert_eq!(wrap_degrees_f32(180.0).to_bits(), (-180.0_f32).to_bits());
        assert_eq!(wrap_degrees_f32(-180.0).to_bits(), (-180.0_f32).to_bits());
        assert_eq!(wrap_degrees_f32(540.0).to_bits(), (-180.0_f32).to_bits());
        assert_eq!(wrap_degrees_f32(-540.0).to_bits(), (-180.0_f32).to_bits());
        assert!(wrap_degrees_f32(f32::NAN).is_nan());

        assert_eq!(wrap_degrees_f64(180.0).to_bits(), (-180.0_f64).to_bits());
        assert_eq!(wrap_degrees_f64(-180.0).to_bits(), (-180.0_f64).to_bits());
        assert_eq!(wrap_degrees_f64(540.0).to_bits(), (-180.0_f64).to_bits());
        assert_eq!(wrap_degrees_f64(-540.0).to_bits(), (-180.0_f64).to_bits());
        assert!(wrap_degrees_f64(f64::NAN).is_nan());

        assert_eq!(wrap_degrees_i32(180), -180);
        assert_eq!(wrap_degrees_i32(-180), -180);
        assert_eq!(wrap_degrees_i32(540), -180);
        assert_eq!(wrap_degrees_i32(-540), -180);
        assert_eq!(wrap_degrees_i32(i32::MIN), -128);
    }

    #[test]
    fn rotation_and_modulo_helpers_match_vanilla() {
        assert_eq!(degrees_difference(170.0, -170.0), 20.0);
        assert_eq!(degrees_difference_abs(170.0, -170.0), 20.0);
        assert_eq!(rot_lerp_f32(0.5, 170.0, -170.0), 180.0);
        assert_eq!(rot_lerp_f64(0.5, 170.0, -170.0), 180.0);
        assert_eq!(approach(10.0, 15.0, -3.0), 13.0);
        assert_eq!(approach(10.0, 12.0, 5.0), 12.0);
        assert_eq!(approach_degrees(170.0, -170.0, 15.0), 185.0);
        assert_eq!(rotate_if_necessary(0.0, 90.0, 30.0), 60.0);
        assert_eq!(rotate_if_necessary(0.0, 90.0, -10.0), 100.0);
        assert_eq!(positive_modulo_f32(-0.25, 1.0), 0.75);
        assert_eq!(positive_modulo_f64(-0.25, 1.0), 0.75);
        assert_eq!(
            positive_modulo_f32(-1e-10, 1.0).to_bits(),
            0.0_f32.to_bits()
        );
    }

    #[test]
    fn random_helpers_match_mth_semantics() {
        let mut r = LegacyRandom::new(42);
        let before = r.state();
        assert_eq!(next_int_between(&mut r, 5, 5), Ok(5));
        assert_eq!(next_int_between(&mut r, 7, 3), Ok(7));
        assert_eq!(r.state(), before);
        assert_eq!(next_int_between(&mut r, i32::MIN, 1), Err(InvalidBound));
        let drawn = next_int_between(&mut r, 10, 20).unwrap();
        assert!((10..=20).contains(&drawn));
        assert_ne!(r.state(), before);

        let mut u = LegacyRandom::new(12345);
        let uuid = create_insecure_uuid(&mut u);
        assert_eq!(uuid[1] & 0xF000, 0x4000);
        assert_eq!((uuid[2] as u32) & 0xC000_0000, 0x8000_0000);
    }

    #[test]
    fn assert_f32_bits_pins_wrap_degrees_and_rot_lerp() {
        crate::assert_f32_bits!(wrap_degrees_f32(180.0), -180.0);
        crate::assert_f32_bits!(wrap_degrees_f32(-180.0), -180.0);
        crate::assert_f32_bits!(wrap_degrees_f32(540.0), -180.0);
        crate::assert_f32_bits!(wrap_degrees_f32(-540.0), -180.0);
        crate::assert_f32_bits!(wrap_degrees_f32(0.0), 0.0, "positive zero");
        crate::assert_f32_bits!(wrap_degrees_f32(-0.0), -0.0, "negative zero");
        assert!(wrap_degrees_f32(f32::NAN).is_nan());

        crate::assert_f32_bits!(degrees_difference(170.0, -170.0), 20.0);
        crate::assert_f32_bits!(degrees_difference(0.0, 180.0), -180.0);
        crate::assert_f32_bits!(degrees_difference(180.0, 180.0), 0.0);
        crate::assert_f32_bits!(rot_lerp_f32(0.5, 170.0, -170.0), 180.0);
        crate::assert_f32_bits!(rot_lerp_f32(0.0, -0.0, -0.0), 0.0);
        crate::assert_f32_bits!(rot_lerp_f32(1.0, 10.0, 370.0), 10.0);
    }
}
