//! JSON integer conversion shared by loot codecs and their evaluators.

/// Decode the signed 32-bit value used by `Codec.INT` and integer ranges.
///
/// The result is widened for JSON-facing integer/range callers. Integer tokens
/// retain their i64/u64 precision; floating representations are truncated and
/// narrowed modulo 2^32, rather than using Rust's saturating float cast. Decimal
/// information already lost by serde_json parsing is tracked in #2105.
pub fn int_value(number: &serde_json::Number) -> i64 {
    if let Some(value) = number.as_i64() {
        return i64::from(value as i32);
    }
    if let Some(value) = number.as_u64() {
        return i64::from(value as i32);
    }
    let bits = number.as_f64().unwrap_or(0.0).to_bits();
    let exponent = ((bits >> 52) & 0x7ff) as i32 - 1023;
    if !(0..84).contains(&exponent) {
        return 0;
    }
    let significand = (bits & ((1_u64 << 52) - 1)) | (1_u64 << 52);
    let mut result = if exponent >= 52 {
        (significand as u32).wrapping_shl((exponent - 52) as u32)
    } else {
        (significand >> (52 - exponent)) as u32
    };
    if bits >> 63 != 0 {
        result = result.wrapping_neg();
    }
    i64::from(result as i32)
}

/// A Java `ArithmeticException` message, kept apart from loot errors so the safe getters can swallow it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Arithmetic(pub String);

impl std::fmt::Display for Arithmetic {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Arithmetic {}

fn overflow() -> Arithmetic {
    Arithmetic("integer overflow".to_owned())
}

fn by_zero() -> Arithmetic {
    Arithmetic("/ by zero".to_owned())
}

/// `ContextIntProvider.longToIntSafe`.
pub fn long_to_int_safe(value: i64) -> Result<i32, Arithmetic> {
    i32::try_from(value)
        .map_err(|_| Arithmetic(format!("Value {value} can't be safely converted to int")))
}

/// `ContextIntProvider.floatToIntSafe`: refuses a non-finite value, then narrows the saturating `(long)` cast.
pub fn float_to_int_safe(value: f32) -> Result<i32, Arithmetic> {
    if !value.is_finite() {
        return Err(Arithmetic(format!(
            "Value {} can't be safely converted to int",
            sunrise_core::java_number::float_to_string(value)
        )));
    }
    long_to_int_safe(value as i64)
}

/// `Math.subtractExact(int, int)`.
pub fn sub_exact(a: i32, b: i32) -> Result<i32, Arithmetic> {
    a.checked_sub(b).ok_or_else(overflow)
}

/// `Math.negateExact(int)`.
pub fn negate_exact(a: i32) -> Result<i32, Arithmetic> {
    a.checked_neg().ok_or_else(overflow)
}

/// `Math.absExact(int)`.
pub fn abs_exact(a: i32) -> Result<i32, Arithmetic> {
    a.checked_abs().ok_or_else(|| {
        Arithmetic("Overflow to represent absolute value of Integer.MIN_VALUE".to_owned())
    })
}

/// `Math.powExact(int, int)`.
pub fn pow_exact(base: i32, exponent: i32) -> Result<i32, Arithmetic> {
    let exponent =
        u32::try_from(exponent).map_err(|_| Arithmetic("Negative exponent".to_owned()))?;
    base.checked_pow(exponent).ok_or_else(overflow)
}

/// Java `int / int`: zero divides by an exception, `MIN / -1` wraps.
pub fn div(a: i32, b: i32) -> Result<i32, Arithmetic> {
    if b == 0 {
        return Err(by_zero());
    }
    Ok(a.wrapping_div(b))
}

/// Java `int % int`: zero divides by an exception, `MIN % -1` is 0.
pub fn rem(a: i32, b: i32) -> Result<i32, Arithmetic> {
    if b == 0 {
        return Err(by_zero());
    }
    Ok(a.wrapping_rem(b))
}

/// `Math.floorDivExact(int, int)`.
pub fn floor_div_exact(a: i32, b: i32) -> Result<i32, Arithmetic> {
    if b == 0 {
        return Err(by_zero());
    }
    if a == i32::MIN && b == -1 {
        return Err(overflow());
    }
    Ok(sunrise_core::jmath::floor_div_i32(a, b))
}

/// `Math.floorMod(int, int)`.
pub fn floor_mod(a: i32, b: i32) -> Result<i32, Arithmetic> {
    if b == 0 {
        return Err(by_zero());
    }
    Ok(sunrise_core::jmath::floor_mod_i32(a, b))
}

#[cfg(test)]
mod tests {
    use super::int_value;

    #[test]
    fn json_int_conversion_pins_controls_and_issue_2105_precision_gaps() {
        // Independent values from the #2105 probe table. The known-gap rows
        // deliberately pin today's representation, not an unimplemented fix. A row whose float
        // parse rounds differently with serde_json's `float_roundtrip` (on in the workspace build,
        // off in this crate's own) is left out: "9007199254740993.0" reads 2 or 0 by build.
        for (token, expected) in [
            ("2.0", 2),
            ("1e1", 10),
            ("1.9", 1),
            ("-1.9", -1),
            ("4294967297", 1),
            ("9007199254740993", 1),
            ("9007199254740995.0", 4), // #2105: Java gives 3.
            ("1e20", 1661992960),
            ("-1e20", -1661992960),
            ("18446744073709551616", 0),
            ("18446744073709551617", 0),   // #2105: Java gives 1.
            ("18446744073709551615.0", 0), // #2105: Java gives -1.
            ("1.9999999999999999999", 2),  // #2105: Java gives 1.
        ] {
            let number: serde_json::Number = serde_json::from_str(token).unwrap();
            assert_eq!(int_value(&number), expected, "{token}; see #2105");
        }
    }
}
