//! Java `String` semantics over UTF-16 code units: trim, strip, `normalizeSpace`, case mapping and template decomposition.
use crate::{java_character::is_whitespace, random::java_string_hash};
use std::cmp::Ordering;

/// The tag and NBT string type: UTF-16 units, so an unpaired surrogate stays distinct from U+FFFD.
pub use crate::nbt::JavaString;

/// `String.length()`: the UTF-16 code units of `text`.
pub fn utf16_len(text: &str) -> usize {
    text.chars().map(char::len_utf16).sum()
}

/// `String.hashCode()` of these units.
pub fn hash_code(units: &[u16]) -> i32 {
    java_string_hash(units.iter().copied())
}

/// `String.compareTo`: unit by unit, then by length. It differs from `str`'s UTF-8 byte order above U+D7FF.
pub fn compare_to(a: &[u16], b: &[u16]) -> Ordering {
    a.cmp(b)
}

/// `String.trim()`: drops every leading and trailing unit up to U+0020, and nothing else.
pub fn java_trim_units(units: &[u16]) -> &[u16] {
    let start = units.iter().position(|&unit| unit > 0x20);
    let Some(start) = start else {
        return &[];
    };
    let end = units
        .iter()
        .rposition(|&unit| unit > 0x20)
        .map_or(start, |i| i + 1);
    &units[start..end]
}

/// `String.trim()` of a Rust string; U+00A0 and the other Unicode spaces stay.
pub fn java_trim(text: &str) -> &str {
    text.trim_matches(|c: char| c <= ' ')
}

fn is_java_whitespace(c: char) -> bool {
    u16::try_from(u32::from(c)).is_ok_and(is_whitespace)
}

/// `String.strip()`: drops `Character.isWhitespace` code points at both ends.
pub fn strip(text: &str) -> &str {
    text.trim_matches(is_java_whitespace)
}

/// `String.stripLeading()`.
pub fn strip_leading(text: &str) -> &str {
    text.trim_start_matches(is_java_whitespace)
}

/// `String.stripTrailing()`.
pub fn strip_trailing(text: &str) -> &str {
    text.trim_end_matches(is_java_whitespace)
}

/// `StringUtils.normalizeSpace` over units: runs of `Character.isWhitespace` become one space, U+00A0 becomes a space, then `trim()`.
pub fn normalize_space_units(units: &[u16]) -> Vec<u16> {
    let mut out = Vec::with_capacity(units.len());
    let mut whitespace_run = 0usize;
    let mut leading = true;
    for &unit in units {
        if is_whitespace(unit) {
            if whitespace_run == 0 && !leading {
                out.push(0x20);
            }
            whitespace_run += 1;
        } else {
            leading = false;
            out.push(if unit == 0xA0 { 0x20 } else { unit });
            whitespace_run = 0;
        }
    }
    if leading {
        return Vec::new();
    }
    if whitespace_run > 0 {
        out.pop();
    }
    java_trim_units(&out).to_vec()
}

/// `StringUtils.normalizeSpace` of a Rust string.
pub fn normalize_space(text: &str) -> String {
    let units: Vec<u16> = text.encode_utf16().collect();
    // Dropping whitespace and rewriting U+00A0 never splits a surrogate pair.
    String::from_utf16(&normalize_space_units(&units)).expect("normalized units stay well-formed")
}

/// `Character.toLowerCase(char)` of one UTF-16 unit; a surrogate unit is unchanged.
pub fn to_lower_unit(unit: u16) -> u16 {
    char::from_u32(u32::from(unit)).map_or(unit, |c| to_lower_char(c) as u32 as u16)
}

/// `Character.toLowerCase(int)`: the simple one-to-one mapping, so U+0130 gives `i` where Rust's full mapping gives two chars.
pub fn to_lower_char(c: char) -> char {
    let mut lower = c.to_lowercase();
    match (lower.next(), lower.next()) {
        (Some(single), None) => single,
        _ => 'i',
    }
}

/// One piece of a decomposed translation template.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TemplatePart<'a> {
    Literal(&'a str),
    /// `%%`.
    Percent,
    /// `%s` or `%n$s`, as a zero-based index into the arguments.
    Argument(usize),
}

/// Why vanilla shows a template verbatim instead of decomposing it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TemplateError {
    /// A `%` that no `%s`, `%n$s` or `%%` form covers.
    StrayPercent,
    /// A conversion other than `s`, or `%%` with a number.
    UnsupportedFormat,
    /// An argument number below 1, past the arguments, or too large for `int`.
    ArgumentIndex,
}

/// `TranslatableContents.decomposeTemplate`: `%s`, `%n$s` and `%%` over `argument_count` arguments.
pub fn decompose_template(
    template: &str,
    argument_count: usize,
) -> Result<Vec<TemplatePart<'_>>, TemplateError> {
    let bytes = template.as_bytes();
    let mut parts = Vec::new();
    let mut current = 0;
    let mut next_argument = 0;
    while let Some(offset) = template[current..].find('%') {
        let start = current + offset;
        if start > current {
            parts.push(TemplatePart::Literal(&template[current..start]));
        }
        let digits_end = start
            + 1
            + bytes[start + 1..]
                .iter()
                .take_while(|b| b.is_ascii_digit())
                .count();
        let (number, conversion_at) =
            if digits_end > start + 1 && bytes.get(digits_end) == Some(&b'$') {
                (Some(&template[start + 1..digits_end]), digits_end + 1)
            } else {
                (None, start + 1)
            };
        let conversion = match bytes.get(conversion_at) {
            None => return Err(TemplateError::UnsupportedFormat),
            Some(&c) if c.is_ascii_alphabetic() || c == b'%' => c,
            Some(_) => return Err(TemplateError::StrayPercent),
        };
        match (conversion, number) {
            (b'%', None) => parts.push(TemplatePart::Percent),
            (b's', number) => {
                let position = match number {
                    Some(digits) => digits
                        .parse::<i32>()
                        .ok()
                        .and_then(|n| usize::try_from(n - 1).ok())
                        .ok_or(TemplateError::ArgumentIndex)?,
                    None => {
                        next_argument += 1;
                        next_argument - 1
                    }
                };
                if position >= argument_count {
                    return Err(TemplateError::ArgumentIndex);
                }
                parts.push(TemplatePart::Argument(position));
            }
            _ => return Err(TemplateError::UnsupportedFormat),
        }
        current = conversion_at + 1;
    }
    if current < template.len() {
        parts.push(TemplatePart::Literal(&template[current..]));
    }
    Ok(parts)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::java_hash_set::JavaHashSet;
    use TemplatePart::{Argument, Literal, Percent};

    fn units(text: &str) -> Vec<u16> {
        text.encode_utf16().collect()
    }

    // Expected values were printed by OpenJDK 27 `Character.toLowerCase(char)`.
    #[test]
    fn lower_case_is_the_simple_mapping() {
        let cases: [(u16, u16); 9] = [
            (0x130, 0x69),
            (0x41, 0x61),
            (0x3a3, 0x3c3),
            (0xc0, 0xe0),
            (0x1e9e, 0xdf),
            (0x1c5, 0x1c6),
            (0x49, 0x69),
            (0x10a0, 0x2d00),
            (0xd800, 0xd800),
        ];
        for (upper, lower) in cases {
            assert_eq!(to_lower_unit(upper), lower, "{upper:#x}");
        }
        assert_eq!(to_lower_char('\u{130}'), 'i');
        assert_eq!(to_lower_char('\u{10400}'), '\u{10428}');
    }

    // Expected values were printed by commons-lang3 3.20.0 `StringUtils.normalizeSpace`.
    #[test]
    fn normalize_space_matches_commons_lang() {
        let cases = [
            ("  \u{a0} x  y\u{a0}\u{a0}z\t\n w \u{2003}", "x y  z w"),
            ("\u{a0}", ""),
            (" \t ", ""),
            ("a\u{a0} b", "a  b"),
            ("\u{1f} x \u{1f}", "x"),
            ("\u{3000}y\u{3000}", "y"),
            ("", ""),
        ];
        for (input, expected) in cases {
            assert_eq!(normalize_space(input), expected, "{input:?}");
        }
    }

    #[test]
    fn trim_cuts_controls_and_strip_cuts_java_whitespace() {
        assert_eq!(java_trim("\u{1f} a\u{20}\u{0}"), "a");
        assert_eq!(java_trim("\u{a0}a\u{a0}"), "\u{a0}a\u{a0}");
        assert_eq!(java_trim("\u{3000}a"), "\u{3000}a");
        assert_eq!(java_trim_units(&[0x20, 0xd800, 0x1f]), [0xd800]);
        assert_eq!(java_trim_units(&[0x20, 0x1f]), [] as [u16; 0]);
        assert_eq!(strip("\u{3000}\u{1f}a\u{2003}"), "a");
        assert_eq!(strip("\u{a0}a\u{85}"), "\u{a0}a\u{85}");
        assert_eq!(strip_leading(" a "), "a ");
        assert_eq!(strip_trailing(" a "), " a");
    }

    #[test]
    fn length_and_order_count_utf16_units() {
        assert_eq!(utf16_len("a\u{e9}\u{1f600}"), 4);
        assert_eq!(
            compare_to(&[0xffff], &units("\u{1f600}")),
            Ordering::Greater
        );
        assert!("\u{ffff}" < "\u{1f600}");
        assert_eq!(hash_code(&units("Aa")), hash_code(&units("BB")));
    }

    #[test]
    fn templates_decompose_like_translatable_contents() {
        assert_eq!(
            decompose_template("a%sb%2$s%%c", 2),
            Ok(vec![
                Literal("a"),
                Argument(0),
                Literal("b"),
                Argument(1),
                Percent,
                Literal("c")
            ])
        );
        assert_eq!(
            decompose_template("%s%1$s", 1),
            Ok(vec![Argument(0), Argument(0)])
        );
        assert_eq!(
            decompose_template("%2$s%s", 2),
            Ok(vec![Argument(1), Argument(0)])
        );
        assert_eq!(decompose_template("", 0), Ok(vec![]));
        assert_eq!(
            decompose_template("plain \u{e9}", 0),
            Ok(vec![Literal("plain \u{e9}")])
        );
        let errors = [
            ("100%", 1, TemplateError::UnsupportedFormat),
            ("%d", 1, TemplateError::UnsupportedFormat),
            ("%S", 1, TemplateError::UnsupportedFormat),
            ("%1$%", 1, TemplateError::UnsupportedFormat),
            ("%1$", 1, TemplateError::UnsupportedFormat),
            ("%5", 1, TemplateError::StrayPercent),
            ("a % b", 1, TemplateError::StrayPercent),
            ("%0$s", 1, TemplateError::ArgumentIndex),
            ("%s", 0, TemplateError::ArgumentIndex),
            ("%s%s", 1, TemplateError::ArgumentIndex),
            ("%99999999999$s", 1, TemplateError::ArgumentIndex),
        ];
        for (template, count, error) in errors {
            assert_eq!(
                decompose_template(template, count),
                Err(error),
                "{template:?}"
            );
        }
    }

    fn keys() -> Vec<JavaString> {
        let text = |s: &str| JavaString::from(s);
        let raw = |units: &[u16]| JavaString(units.to_vec());
        let mut keys = vec![
            raw(&[0xd800]),
            raw(&[0xdc00]),
            text("a"),
            text("\u{1f600}"),
            raw(&[0xd83d]),
            raw(&[0xde00]),
            text("Aa"),
            text("BB"),
            text("tag"),
            text("boss"),
            raw(&[0xd800, 0xd800]),
            JavaString(
                "x".encode_utf16()
                    .chain([0xdfff])
                    .chain("y".encode_utf16())
                    .collect(),
            ),
            text("\u{e9}"),
            text("nbsp\u{a0}"),
            text("\u{fffd}"),
        ];
        keys.extend((1..=7).map(|i| text(&format!("t{i}"))));
        keys
    }

    fn positions(set: &JavaHashSet<JavaString>, keys: &[JavaString]) -> Vec<usize> {
        set.iter()
            .map(|key| keys.iter().position(|k| k == key).unwrap())
            .collect()
    }

    // Expected orders were printed by OpenJDK 27 `HashSet<String>` over the same strings, lone surrogates included.
    #[test]
    fn a_java_string_set_follows_hash_set_order_with_unpaired_surrogates() {
        let keys = keys();
        let mut set = JavaHashSet::default();
        set.extend(keys.iter().cloned());
        assert_eq!(
            positions(&set, &keys),
            [
                0, 1, 5, 6, 7, 18, 2, 19, 20, 9, 21, 12, 11, 13, 3, 8, 10, 4, 14, 15, 16, 17
            ]
        );
        assert!(set.contains(&keys[0]) && set.contains(&keys[14]));
        set.clear();
        set.extend((0..6).map(|i| keys[i * 3 % 22].clone()));
        assert_eq!(positions(&set, &keys), [0, 6, 9, 12, 3, 15]);
    }
}
