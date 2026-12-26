//! Built-in Molang `math.*` functions matching GeckoLib 26.3's `com.geckolib.loading.math.function.*`.
//!
//! Angle units match GeckoLib 26.3's classes:
//! - `SinFunction`, `CosFunction`: input in **degrees** (`* Mth.DEG_TO_RAD`).
//! - `ATan2Function`: output in **degrees** (`* Mth.RAD_TO_DEG`).
//! - `ASinFunction`, `ACosFunction`, `ATanFunction`: output in **radians**.

use mod_api::{java_math, mth};
use std::f64::consts::PI;
use std::sync::atomic::{AtomicU64, Ordering};

/// Java `(int) d` narrowing conversion: NaN -> 0, out-of-range saturates to `i32::MIN..=i32::MAX`.
#[inline]
pub(crate) fn java_to_int(v: f64) -> i32 {
    if v.is_nan() {
        0
    } else if v >= f64::from(i32::MAX) {
        i32::MAX
    } else if v <= f64::from(i32::MIN) {
        i32::MIN
    } else {
        v as i32
    }
}

/// Java `(long) d` narrowing conversion: NaN -> 0, out-of-range saturates to `i64::MIN..=i64::MAX`.
#[inline]
pub(crate) fn java_to_long(v: f64) -> i64 {
    if v.is_nan() {
        0
    } else if v >= i64::MAX as f64 {
        i64::MAX
    } else if v <= i64::MIN as f64 {
        i64::MIN
    } else {
        v as i64
    }
}

/// Vanilla `Mth.floor(double)` (`int i = (int)d; return d < (double)i ? i - 1 : i;`).
#[inline]
fn mth_floor(v: f64) -> i32 {
    let i = java_to_int(v);
    if v < f64::from(i) {
        i.saturating_sub(1)
    } else {
        i
    }
}

/// Vanilla `Mth.ceil(double)` (`int i = (int)d; return d > (double)i ? i + 1 : i;`).
#[inline]
fn mth_ceil(v: f64) -> i32 {
    let i = java_to_int(v);
    if v > f64::from(i) {
        i.saturating_add(1)
    } else {
        i
    }
}

/// All built-in Molang math functions supported by GeckoLib 26.3.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BuiltinFunction {
    Abs,
    ACos,
    ASin,
    ATan,
    ATan2,
    Ceil,
    Clamp,
    Cos,
    DieRoll,
    DieRollInteger,
    Exp,
    Floor,
    HermiteBlend,
    Lerp,
    LerpRotate,
    Ln,
    Max,
    Min,
    MinAngle,
    Mod,
    Pi,
    Pow,
    Random,
    RandomInteger,
    Round,
    Sin,
    Sqrt,
    ToDeg,
    ToRad,
    Trunc,
}

impl BuiltinFunction {
    /// Look up a built-in Molang function by its lowercase name (e.g. `"math.sin"`).
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "math.abs" => Some(Self::Abs),
            "math.acos" => Some(Self::ACos),
            "math.asin" => Some(Self::ASin),
            "math.atan" => Some(Self::ATan),
            "math.atan2" => Some(Self::ATan2),
            "math.ceil" => Some(Self::Ceil),
            "math.clamp" => Some(Self::Clamp),
            "math.cos" => Some(Self::Cos),
            "math.die_roll" => Some(Self::DieRoll),
            "math.die_roll_integer" => Some(Self::DieRollInteger),
            "math.exp" => Some(Self::Exp),
            "math.floor" => Some(Self::Floor),
            "math.hermite_blend" => Some(Self::HermiteBlend),
            "math.lerp" => Some(Self::Lerp),
            "math.lerprotate" => Some(Self::LerpRotate),
            "math.ln" => Some(Self::Ln),
            "math.max" => Some(Self::Max),
            "math.min" => Some(Self::Min),
            "math.min_angle" => Some(Self::MinAngle),
            "math.mod" => Some(Self::Mod),
            "math.pi" => Some(Self::Pi),
            "math.pow" => Some(Self::Pow),
            "math.random" => Some(Self::Random),
            "math.random_integer" => Some(Self::RandomInteger),
            "math.round" => Some(Self::Round),
            "math.sin" => Some(Self::Sin),
            "math.sqrt" => Some(Self::Sqrt),
            "math.to_deg" => Some(Self::ToDeg),
            "math.to_rad" => Some(Self::ToRad),
            "math.trunc" => Some(Self::Trunc),
            _ => None,
        }
    }

    /// Minimum argument count required by this function (matching each GeckoLib 26.3 `getMinArgs`).
    pub const fn min_args(self) -> usize {
        match self {
            Self::Pi => 0,
            Self::Abs
            | Self::ACos
            | Self::ASin
            | Self::ATan
            | Self::Ceil
            | Self::Cos
            | Self::Exp
            | Self::Floor
            | Self::HermiteBlend
            | Self::Ln
            | Self::MinAngle
            | Self::Random
            | Self::RandomInteger
            | Self::Round
            | Self::Sin
            | Self::Sqrt
            | Self::ToDeg
            | Self::ToRad
            | Self::Trunc => 1,
            Self::ATan2 | Self::Max | Self::Min | Self::Mod | Self::Pow => 2,
            Self::Clamp | Self::DieRoll | Self::DieRollInteger | Self::Lerp | Self::LerpRotate => 3,
        }
    }

    /// Whether this function call is non-deterministic for the given argument count.
    /// Matches GeckoLib 26.3 `RandomFunction`/`RandomIntegerFunction` (`argc < 3`) and
    /// `DieRollFunction`/`DieRollIntegerFunction` (`argc < 4`).
    pub const fn is_non_deterministic(self, argc: usize) -> bool {
        match self {
            Self::Random | Self::RandomInteger => argc < 3,
            Self::DieRoll | Self::DieRollInteger => argc < 4,
            _ => false,
        }
    }

    /// Evaluate the function on already-evaluated arguments.
    pub fn eval_values(self, args: &[f64]) -> f64 {
        let a = |i: usize| args[i];
        match self {
            // AbsFunction: Math.abs(v)
            Self::Abs => a(0).abs(),
            // ACosFunction: returns radians; >= 1 -> 0, <= -1 -> PI, else Math.acos(v)
            Self::ACos => {
                let v = a(0);
                if v >= 1.0 {
                    0.0
                } else if v <= -1.0 {
                    PI
                } else {
                    java_math::acos(v)
                }
            }
            // ASinFunction: returns radians; >= 1 -> PI/2, == 0 -> 0, <= -1 -> -PI/2, else Math.asin(v)
            Self::ASin => {
                let v = a(0);
                if v >= 1.0 {
                    PI / 2.0
                } else if v == 0.0 {
                    0.0
                } else if v <= -1.0 {
                    -PI / 2.0
                } else {
                    java_math::asin(v)
                }
            }
            // ATanFunction: returns radians; == 0 -> 0, else Math.atan(v)
            Self::ATan => {
                let v = a(0);
                if v == 0.0 { 0.0 } else { java_math::atan(v) }
            }
            // ATan2Function: Math.atan2(y, x) * Mth.RAD_TO_DEG
            Self::ATan2 => java_math::atan2(a(0), a(1)) * f64::from(mth::RAD_TO_DEG),
            // CeilFunction: Math.ceil(v)
            Self::Ceil => a(0).ceil(),
            // ClampFunction: Mth.clamp(v, min, max) -> v < min ? min : Math.min(v, max); never panics
            Self::Clamp => {
                let val = a(0);
                let max = a(2);
                if val < a(1) {
                    a(1)
                } else if val.is_nan() || max.is_nan() {
                    f64::NAN
                } else {
                    val.min(max)
                }
            }
            // CosFunction: Mth.cos((float)v * Mth.DEG_TO_RAD) (shared vanilla 65536-entry sine table)
            Self::Cos => f64::from(mth::cos(f64::from((a(0) as f32) * mth::DEG_TO_RAD))),
            // DieRollFunction: rolls = (int)Math.floor(a0), optional 4th arg seed
            Self::DieRoll => {
                let rolls = java_to_int(a(0).floor());
                if rolls <= 0 {
                    return 0.0;
                }
                let min = a(1);
                let max = a(2);
                let mut sum = 0.0;
                if let Some(&seed) = args.get(3) {
                    let mut rng = JavaRandom::new(java_to_long(seed));
                    for _ in 0..rolls {
                        sum += min + rng.next_double() * (max - min);
                    }
                } else {
                    for _ in 0..rolls {
                        sum += min + next_unit_f64() * (max - min);
                    }
                }
                sum
            }
            // DieRollIntegerFunction: rolls = (int)Math.floor(a0), Mth.floor(min), Mth.ceil(max);
            // each roll is min + Random.nextInt(max + 1 - min) in int arithmetic. Java throws on
            // a bound that overflows to zero or below; Molang has no exception to give, so 0.
            Self::DieRollInteger => {
                let rolls = java_to_int(a(0).floor());
                if rolls <= 0 {
                    return 0.0;
                }
                let min_v = mth_floor(a(1));
                let max_v = mth_ceil(a(2));
                let lo = min_v.min(max_v);
                let hi = min_v.max(max_v);
                let bound = hi.wrapping_add(1).wrapping_sub(lo);
                if bound <= 0 {
                    return 0.0;
                }
                let mut rng = args.get(3).map(|&seed| JavaRandom::new(java_to_long(seed)));
                let mut sum: i32 = 0;
                for _ in 0..rolls {
                    let draw = match rng.as_mut() {
                        Some(rng) => rng.next_int_bound(bound),
                        None => (next_u64() % bound as u64) as i32,
                    };
                    sum = sum.wrapping_add(lo.wrapping_add(draw));
                }
                f64::from(sum)
            }
            // ExpFunction: Math.exp((float)v)
            Self::Exp => java_math::exp(f64::from(a(0) as f32)),
            // FloorFunction: Math.floor(v)
            Self::Floor => a(0).floor(),
            // HermiteBlendFunction: 3x^2 - 2x^3
            Self::HermiteBlend => {
                let x = a(0);
                3.0 * x * x - 2.0 * x * x * x
            }
            // LerpFunction: Mth.lerp(delta, start, end)
            Self::Lerp => {
                let start = a(0);
                let end = a(1);
                let delta = a(2);
                start + (end - start) * delta
            }
            // LerpRotFunction: MiscUtil.lerpYaw(delta, start, end)
            Self::LerpRotate => lerp_yaw(a(2), a(0), a(1)),
            // LogFunction: Math.log(v)
            Self::Ln => java_math::log(a(0)),
            // MaxFunction: Math.max(a, b)
            Self::Max => {
                let x = a(0);
                let y = a(1);
                if x.is_nan() || y.is_nan() {
                    f64::NAN
                } else {
                    x.max(y)
                }
            }
            // MinFunction: Math.min(a, b)
            Self::Min => {
                let x = a(0);
                let y = a(1);
                if x.is_nan() || y.is_nan() {
                    f64::NAN
                } else {
                    x.min(y)
                }
            }
            // MinAngleFunction: Mth.wrapDegrees(v)
            Self::MinAngle => wrap_degrees(a(0)),
            // ModFunction: modulo == 0 ? 0 : value % modulo
            Self::Mod => {
                let x = a(0);
                let y = a(1);
                if y == 0.0 { 0.0 } else { x % y }
            }
            // PiFunction: Math.PI
            Self::Pi => PI,
            // PowFunction: Math.pow(a, b)
            Self::Pow => java_math::pow(a(0), a(1)),
            // RandomFunction: 1 arg -> r * a; 2 args -> min + r*(max-min); 3 args -> seeded
            Self::Random => {
                let value_a = a(0);
                let r = if let Some(&seed) = args.get(2) {
                    let mut rng = JavaRandom::new(java_to_long(seed));
                    rng.next_double()
                } else {
                    next_unit_f64()
                };
                if let Some(&value_b) = args.get(1) {
                    let min = value_a.min(value_b);
                    let max = value_a.max(value_b);
                    min + r * (max - min)
                } else {
                    r * value_a
                }
            }
            // RandomIntegerFunction: 1 arg -> ThreadLocalRandom.nextInt(min(a+1,0), max(a+1,0));
            // 2/3 args -> min + Random.nextInt(max + 1 - min), seeded by the third. Java throws on
            // an empty range or a bound that overflows to zero or below; Molang has no exception
            // to give, so 0.
            Self::RandomInteger => {
                let value_a = java_to_int(java_math::round(a(0)) as f64);
                if let Some(&raw_b) = args.get(1) {
                    let value_b = java_to_int(java_math::round(raw_b) as f64);
                    let lo = value_a.min(value_b);
                    let hi = value_a.max(value_b);
                    let bound = hi.wrapping_add(1).wrapping_sub(lo);
                    if bound <= 0 {
                        return 0.0;
                    }
                    let draw = match args.get(2) {
                        Some(&seed) => JavaRandom::new(java_to_long(seed)).next_int_bound(bound),
                        None => (next_u64() % bound as u64) as i32,
                    };
                    f64::from(lo.wrapping_add(draw))
                } else {
                    let end = value_a.wrapping_add(1);
                    let lo = end.min(0);
                    let hi = end.max(0);
                    if lo == hi {
                        return 0.0;
                    }
                    let span = (i64::from(hi) - i64::from(lo)) as u64;
                    (i64::from(lo) + (next_u64() % span) as i64) as f64
                }
            }
            // RoundFunction: (double)Math.round(v)
            Self::Round => java_math::round(a(0)) as f64,
            // SinFunction: Math.sin(v * Mth.DEG_TO_RAD)
            Self::Sin => java_math::sin(a(0) * f64::from(mth::DEG_TO_RAD)),
            // SqrtFunction: Math.sqrt(Math.max(0, v))
            Self::Sqrt => {
                let v = a(0);
                if v.is_nan() {
                    f64::NAN
                } else if v <= 0.0 {
                    0.0
                } else {
                    v.sqrt()
                }
            }
            // ToDegFunction: Math.toDegrees(v)
            Self::ToDeg => a(0) * (180.0 / PI),
            // ToRadFunction: Math.toRadians(v)
            Self::ToRad => a(0) * (PI / 180.0),
            // TruncateFunction: (double)(long)v
            Self::Trunc => java_to_long(a(0)) as f64,
        }
    }
}

/// Wrap an angle in degrees to `[-180, 180)` (vanilla `Mth.wrapDegrees`).
pub fn wrap_degrees(mut degrees: f64) -> f64 {
    degrees %= 360.0;
    if degrees >= 180.0 {
        degrees -= 360.0;
    }
    if degrees < -180.0 {
        degrees += 360.0;
    }
    degrees
}

/// Shortest-arc degree interpolation matching GeckoLib's `MiscUtil.lerpYaw`.
pub fn lerp_yaw(delta: f64, start: f64, end: f64) -> f64 {
    let start = wrap_degrees(start);
    let end = wrap_degrees(end);
    let diff = wrap_degrees(end - start);
    start + diff * delta
}

/// Exact `java.util.Random` 48-bit LCG for seeded `math.random*` / `math.die_roll*`.
struct JavaRandom {
    seed: u64,
}

impl JavaRandom {
    const MULTIPLIER: u64 = 0x5DEECE66D;
    const ADDEND: u64 = 0xB;
    const MASK: u64 = (1u64 << 48) - 1;

    fn new(seed: i64) -> Self {
        Self {
            seed: ((seed as u64) ^ Self::MULTIPLIER) & Self::MASK,
        }
    }

    fn next(&mut self, bits: u32) -> u32 {
        self.seed = self
            .seed
            .wrapping_mul(Self::MULTIPLIER)
            .wrapping_add(Self::ADDEND)
            & Self::MASK;
        (self.seed >> (48 - bits)) as u32
    }

    fn next_double(&mut self) -> f64 {
        let hi = u64::from(self.next(26)) << 27;
        let lo = u64::from(self.next(27));
        ((hi + lo) as f64) * (1.0 / ((1u64 << 53) as f64))
    }

    /// `Random.nextInt(bound)` for `bound > 0`.
    fn next_int_bound(&mut self, bound: i32) -> i32 {
        let mut r = self.next(31) as i32;
        let m = bound - 1;
        if bound & m == 0 {
            return ((i64::from(bound) * i64::from(r)) >> 31) as i32;
        }
        let mut u = r;
        loop {
            r = u % bound;
            if u.wrapping_sub(r).wrapping_add(m) >= 0 {
                return r;
            }
            u = self.next(31) as i32;
        }
    }
}

/// Fast lock-free xorshift64* PRNG for unseeded Molang `math.random` / `math.die_roll`.
fn next_u64() -> u64 {
    static STATE: AtomicU64 = AtomicU64::new(0x9E37_79B9_7F4A_7C15);
    let mut x = STATE.load(Ordering::Relaxed);
    loop {
        let mut next = x;
        next ^= next >> 12;
        next ^= next << 25;
        next ^= next >> 27;
        match STATE.compare_exchange_weak(x, next, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => return next.wrapping_mul(0x2545_F491_4F6C_DD1D),
            Err(current) => x = current,
        }
    }
}

fn next_unit_f64() -> f64 {
    ((next_u64() >> 11) as f64) * (1.0 / ((1u64 << 53) as f64))
}
