use sunrise_core::{random::java_string_hash, text::parse_java_long};

/// WorldOptions.parseSeed: trim Java's space-or-control units, then parse a
/// long or hash the exact original UTF-16. An empty string requests a new seed.
pub fn parse_seed(units: &[u16]) -> Option<i64> {
    let start = units.iter().position(|&unit| unit > 0x20)?;
    let end = units.iter().rposition(|&unit| unit > 0x20).unwrap() + 1;
    let text = &units[start..end];
    Some(
        String::from_utf16(text)
            .ok()
            .and_then(|s| parse_java_long(&s))
            .unwrap_or_else(|| i64::from(java_string_hash(text.iter().copied()))),
    )
}

#[cfg(test)]
mod tests {
    use super::parse_seed;

    fn seed(s: &str) -> Option<i64> {
        parse_seed(&s.encode_utf16().collect::<Vec<u16>>())
    }

    #[test]
    fn seed_text_trims_java_control_units_and_keeps_nbsp() {
        // String.trim drops control units <= 0x20 (Rust str::trim keeps U+0001).
        assert_eq!(seed("\u{1}42\u{1f}"), Some(42));
        // U+00A0 is above 0x20: Java keeps it, so it is hashed ("\u{a0}".hashCode() == 160).
        assert_eq!(seed("\u{a0}"), Some(160));
        // Only trimmable units -> no seed (WorldOptions.randomSeed).
        assert_eq!(seed(" \u{1}\t"), None);
    }
}
