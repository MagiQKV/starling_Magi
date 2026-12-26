//! Animation easing functions matching GeckoLib 26.3's `EasingType` (30+ easings, Step,
//! Catmull-Rom spline).
//!
//! The `Step` function carries Boris Chumichev's MIT License notice as in GeckoLib 26.3.

use crate::math::{MathValue, MolangContext};
use std::f64::consts::PI;

/// Built-in easing curves supported by GeckoLib 26.3.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum EasingType {
    #[default]
    Linear,
    Step,
    EaseInSine,
    EaseOutSine,
    EaseInOutSine,
    EaseInQuad,
    EaseOutQuad,
    EaseInOutQuad,
    EaseInCubic,
    EaseOutCubic,
    EaseInOutCubic,
    EaseInQuart,
    EaseOutQuart,
    EaseInOutQuart,
    EaseInQuint,
    EaseOutQuint,
    EaseInOutQuint,
    EaseInExpo,
    EaseOutExpo,
    EaseInOutExpo,
    EaseInCirc,
    EaseOutCirc,
    EaseInOutCirc,
    EaseInBack,
    EaseOutBack,
    EaseInOutBack,
    EaseInElastic,
    EaseOutElastic,
    EaseInOutElastic,
    EaseInBounce,
    EaseOutBounce,
    EaseInOutBounce,
    CatmullRom,
}

impl EasingType {
    /// Parse an easing name (case-insensitive) from Bedrock/GeckoLib animation JSON.
    /// Unknown names default to [`EasingType::Linear`], matching GeckoLib's `EasingType.fromString`.
    pub fn from_name(name: &str) -> Self {
        match name.to_ascii_lowercase().as_str() {
            "linear" | "none" => Self::Linear,
            "step" => Self::Step,
            "easeinsine" => Self::EaseInSine,
            "easeoutsine" => Self::EaseOutSine,
            "easeinoutsine" => Self::EaseInOutSine,
            "easeinquad" => Self::EaseInQuad,
            "easeoutquad" => Self::EaseOutQuad,
            "easeinoutquad" => Self::EaseInOutQuad,
            "easeincubic" => Self::EaseInCubic,
            "easeoutcubic" => Self::EaseOutCubic,
            "easeinoutcubic" => Self::EaseInOutCubic,
            "easeinquart" => Self::EaseInQuart,
            "easeoutquart" => Self::EaseOutQuart,
            "easeinoutquart" => Self::EaseInOutQuart,
            "easeinquint" => Self::EaseInQuint,
            "easeoutquint" => Self::EaseOutQuint,
            "easeinoutquint" => Self::EaseInOutQuint,
            "easeinexpo" => Self::EaseInExpo,
            "easeoutexpo" => Self::EaseOutExpo,
            "easeinoutexpo" => Self::EaseInOutExpo,
            "easeincirc" => Self::EaseInCirc,
            "easeoutcirc" => Self::EaseOutCirc,
            "easeinoutcirc" => Self::EaseInOutCirc,
            "easeinback" => Self::EaseInBack,
            "easeoutback" => Self::EaseOutBack,
            "easeinoutback" => Self::EaseInOutBack,
            "easeinelastic" => Self::EaseInElastic,
            "easeoutelastic" => Self::EaseOutElastic,
            "easeinoutelastic" => Self::EaseInOutElastic,
            "easeinbounce" => Self::EaseInBounce,
            "easeoutbounce" => Self::EaseOutBounce,
            "easeinoutbounce" => Self::EaseInOutBounce,
            "catmullrom" => Self::CatmullRom,
            _ => Self::Linear,
        }
    }

    /// Evaluate the 1D easing curve `f(t)` for `t` in `[0, 1]` with optional easing parameter `arg`.
    pub fn transform(self, t: f64, arg: Option<f64>) -> f64 {
        match self {
            Self::Linear => t,
            Self::Step => step(t, arg),
            Self::EaseInSine => sine(t),
            Self::EaseOutSine => ease_out(t, sine),
            Self::EaseInOutSine => ease_in_out(t, sine),
            Self::EaseInQuad => quadratic(t),
            Self::EaseOutQuad => ease_out(t, quadratic),
            Self::EaseInOutQuad => ease_in_out(t, quadratic),
            Self::EaseInCubic => cubic(t),
            Self::EaseOutCubic => ease_out(t, cubic),
            Self::EaseInOutCubic => ease_in_out(t, cubic),
            Self::EaseInQuart => t.powi(4),
            Self::EaseOutQuart => ease_out(t, |x| x.powi(4)),
            Self::EaseInOutQuart => ease_in_out(t, |x| x.powi(4)),
            Self::EaseInQuint => t.powi(5),
            Self::EaseOutQuint => ease_out(t, |x| x.powi(5)),
            Self::EaseInOutQuint => ease_in_out(t, |x| x.powi(5)),
            Self::EaseInExpo => exp(t),
            Self::EaseOutExpo => ease_out(t, exp),
            Self::EaseInOutExpo => ease_in_out(t, exp),
            Self::EaseInCirc => circle(t),
            Self::EaseOutCirc => ease_out(t, circle),
            Self::EaseInOutCirc => ease_in_out(t, circle),
            Self::EaseInBack => back(t, arg),
            Self::EaseOutBack => ease_out(t, |x| back(x, arg)),
            Self::EaseInOutBack => ease_in_out(t, |x| back(x, arg)),
            Self::EaseInElastic => elastic(t, arg),
            Self::EaseOutElastic => ease_out(t, |x| elastic(x, arg)),
            Self::EaseInOutElastic => ease_in_out(t, |x| elastic(x, arg)),
            Self::EaseInBounce => bounce(t, arg),
            Self::EaseOutBounce => ease_out(t, |x| bounce(x, arg)),
            Self::EaseInOutBounce => ease_in_out(t, |x| bounce(x, arg)),
            Self::CatmullRom => ease_in_out(t, catmull_rom_approx),
        }
    }

    /// Interpolate between `from` and `to` at `delta`, using `easing_args` (including Catmull-Rom
    /// control points `[p0, p3]` when `self == EasingType::CatmullRom`).
    pub fn apply(
        self,
        delta: f64,
        from: f64,
        to: f64,
        easing_args: &[MathValue],
        ctx: &mut MolangContext<'_>,
    ) -> f64 {
        if delta >= 1.0 {
            return to;
        }
        if self == Self::CatmullRom && easing_args.len() >= 2 {
            let p0 = easing_args[0].eval(ctx);
            let p3 = easing_args[1].eval(ctx);
            return catmull_rom_spline(delta, p0, from, to, p3);
        }
        let first_arg = easing_args.first().map(|v| v.eval(ctx));
        let factor = self.transform(delta, first_arg);
        from + (to - from) * factor
    }
}

/// Centripetal Catmull-Rom spline point over `(p0, p1, p2, p3)` at `delta`.
pub fn catmull_rom_spline(delta: f64, p0: f64, p1: f64, p2: f64, p3: f64) -> f64 {
    0.5 * (2.0 * p1
        + (p2 - p0) * delta
        + (2.0 * p0 - 5.0 * p1 + 4.0 * p2 - p3) * delta * delta
        + (3.0 * p1 - p0 - 3.0 * p2 + p3) * delta * delta * delta)
}

fn ease_out(t: f64, f: impl Fn(f64) -> f64) -> f64 {
    1.0 - f(1.0 - t)
}

fn ease_in_out(t: f64, f: impl Fn(f64) -> f64) -> f64 {
    if t < 0.5 {
        f(t * 2.0) / 2.0
    } else {
        1.0 - f((1.0 - t) * 2.0) / 2.0
    }
}

fn quadratic(n: f64) -> f64 {
    n * n
}

fn cubic(n: f64) -> f64 {
    n * n * n
}

fn sine(n: f64) -> f64 {
    1.0 - mod_api::java_math::cos(n * PI / 2.0)
}

fn circle(n: f64) -> f64 {
    1.0 - (1.0 - n * n).max(0.0).sqrt()
}

fn exp(n: f64) -> f64 {
    mod_api::java_math::pow(2.0, 10.0 * (n - 1.0))
}

fn elastic(t: f64, n: Option<f64>) -> f64 {
    let n2 = n.unwrap_or(1.0);
    let c = mod_api::java_math::cos(t * PI / 2.0);
    1.0 - c * c * c * mod_api::java_math::cos(t * n2 * PI)
}

fn bounce(t: f64, n: Option<f64>) -> f64 {
    let n2 = n.unwrap_or(0.5);
    let one = (121.0 / 16.0) * t * t;
    let two = (121.0 / 4.0) * n2 * (t - 6.0 / 11.0).powi(2) + 1.0 - n2;
    let three = 121.0 * n2 * n2 * (t - 9.0 / 11.0).powi(2) + 1.0 - n2 * n2;
    let four = 484.0 * n2 * n2 * n2 * (t - 10.5 / 11.0).powi(2) + 1.0 - n2 * n2 * n2;
    one.min(two).min(three.min(four))
}

fn back(t: f64, n: Option<f64>) -> f64 {
    let n2 = n.map_or(1.70158, |v| v * 1.70158);
    t * t * ((n2 + 1.0) * t - n2)
}

fn catmull_rom_approx(n: f64) -> f64 {
    0.5 * (2.0 * (n + 1.0)
        + 2.0
        + (2.0 * n - 5.0 * (n + 1.0) + 4.0 * (n + 2.0) - (n + 3.0))
        + (3.0 * (n + 1.0) - n - 3.0 * (n + 2.0) + (n + 3.0)))
}

// MIT License, Copyright (c) 2015 Boris Chumichev (ported from GeckoLib EasingType#step).
fn step(t: f64, n: Option<f64>) -> f64 {
    let steps = (n.unwrap_or(2.0).max(2.0)) as usize;
    if t < 0.0 {
        return 0.0;
    }
    let step_length = 1.0 / (steps as f64);
    let max_result = ((steps - 1) as f64) * step_length;
    if t > max_result {
        return max_result;
    }
    let mut left = 0usize;
    let mut right = steps - 1;
    while right - left != 1 {
        let mid = left + (right - left) / 2;
        if t >= (mid as f64) * step_length {
            left = mid;
        } else {
            right = mid;
        }
    }
    (left as f64) * step_length
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endpoints_and_known_values() {
        let mut ctx = MolangContext::empty();
        assert!((EasingType::Linear.apply(0.5, 0.0, 10.0, &[], &mut ctx) - 5.0).abs() < 1e-9);
        assert!((EasingType::EaseInQuad.apply(0.5, 0.0, 10.0, &[], &mut ctx) - 2.5).abs() < 1e-9);
        assert!((EasingType::EaseOutQuad.apply(0.5, 0.0, 10.0, &[], &mut ctx) - 7.5).abs() < 1e-9);
        assert!((EasingType::EaseInCubic.apply(0.5, 0.0, 8.0, &[], &mut ctx) - 1.0).abs() < 1e-9);
        assert!((EasingType::Step.apply(0.25, 0.0, 10.0, &[], &mut ctx) - 0.0).abs() < 1e-9);
        assert!((EasingType::Step.apply(0.75, 0.0, 10.0, &[], &mut ctx) - 5.0).abs() < 1e-9);
        assert!((EasingType::Linear.apply(1.0, 0.0, 10.0, &[], &mut ctx) - 10.0).abs() < 1e-9);
    }

    #[test]
    fn catmull_rom_spline_midpoint() {
        let mid = catmull_rom_spline(0.5, 0.0, 0.0, 1.0, 1.0);
        assert!((mid - 0.5).abs() < 1e-9);
    }
}
