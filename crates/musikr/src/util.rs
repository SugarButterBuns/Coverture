//! Small string/number helpers that reproduce the exact semantics of the Kotlin/Java standard
//! library calls the original musikr relied on (`String.toIntOrNull`, `toFloatOrNull`,
//! `trim`, `splitEscaped`, ...). Keeping these in one place makes the behavioural parity explicit.

use icu_properties::CodePointMapData;
use icu_properties::props::{GeneralCategory, GeneralCategoryGroup};

/// Split a string by `selector`, honouring `\`-escaped separators (Kotlin `splitEscaped`).
///
/// A trailing empty segment is dropped, but empty segments in the middle are kept, exactly like
/// the original.
pub fn split_escaped(s: &str, selector: impl Fn(char) -> bool) -> Vec<String> {
    let chars: Vec<char> = s.chars().collect();
    let mut split = Vec::new();
    let mut current = String::new();
    let mut i = 0;
    while i < chars.len() {
        let a = chars[i];
        let b = chars.get(i + 1).copied();
        if selector(a) {
            split.push(std::mem::take(&mut current));
            i += 1;
            continue;
        }
        match b {
            Some(b) if a == '\\' && selector(b) => {
                current.push(b);
                i += 2;
            }
            _ => {
                current.push(a);
                i += 1;
            }
        }
    }
    if !current.is_empty() {
        split.push(current);
    }
    split
}

/// Kotlin `Char.isWhitespace()`: `Character.isWhitespace(c) || Character.isSpaceChar(c)`.
pub fn is_kotlin_whitespace(c: char) -> bool {
    // Character.isWhitespace: Unicode space separators except non-breaking ones, plus the ASCII
    // controls \t \n \u000B \f \r and \u001C-\u001F. isSpaceChar: Zs/Zl/Zp (incl. NBSP).
    matches!(c, '\t' | '\n' | '\u{000B}' | '\u{000C}' | '\r' | '\u{001C}'..='\u{001F}')
        || matches!(
            CodePointMapData::<GeneralCategory>::new().get(c),
            GeneralCategory::SpaceSeparator
                | GeneralCategory::LineSeparator
                | GeneralCategory::ParagraphSeparator
        )
}

/// Kotlin `String.trim()` (uses [`is_kotlin_whitespace`]).
pub fn kotlin_trim(s: &str) -> &str {
    s.trim_matches(is_kotlin_whitespace)
}

/// Kotlin `String.isBlank()`.
pub fn is_blank(s: &str) -> bool {
    s.chars().all(is_kotlin_whitespace)
}

/// `String.correctWhitespace()`: trimmed, or `None` if blank.
pub fn correct_whitespace(s: &str) -> Option<String> {
    let t = kotlin_trim(s);
    if t.is_empty() { None } else { Some(t.to_owned()) }
}

/// `List<String>.correctWhitespace()`: trims each value and drops blank ones.
pub fn correct_whitespace_list<S: AsRef<str>>(values: &[S]) -> Vec<String> {
    values.iter().filter_map(|v| correct_whitespace(v.as_ref())).collect()
}

/// Whether `c` is a Unicode decimal digit (general category Nd), like Java's
/// `Character.isDigit` and ICU's `\d`.
pub fn is_unicode_digit(c: char) -> bool {
    if c.is_ascii_digit() {
        return true;
    }
    if c.is_ascii() {
        return false;
    }
    GeneralCategoryGroup::DecimalNumber.contains(CodePointMapData::<GeneralCategory>::new().get(c))
}

/// The decimal value of a Unicode Nd character (Java `Character.digit(c, 10)` for decimal digits).
///
/// Unicode guarantees every Nd character belongs to a contiguous run of ten code points whose first
/// element has value 0, so the value is the distance to the start of the run modulo 10.
pub fn unicode_digit_value(c: char) -> Option<u32> {
    if let Some(d) = c.to_digit(10) {
        return Some(d);
    }
    if !is_unicode_digit(c) {
        return None;
    }
    let mut start = c as u32;
    while start > 0 {
        match char::from_u32(start - 1) {
            Some(p) if is_unicode_digit(p) => start -= 1,
            _ => break,
        }
    }
    Some((c as u32 - start) % 10)
}

/// Kotlin `String.toIntOrNull()` (radix 10): optional `+`/`-` sign followed by one or more
/// (Unicode) decimal digits, `None` on overflow.
pub fn to_int_or_null(s: &str) -> Option<i32> {
    to_int_radix_or_null(s, 10)
}

/// Kotlin `String.toIntOrNull(radix)` for radix 10 or 16 (ASCII hex letters only).
pub fn to_int_radix_or_null(s: &str, radix: u32) -> Option<i32> {
    let mut chars = s.chars().peekable();
    let negative = match chars.peek()? {
        '-' => {
            chars.next();
            true
        }
        '+' => {
            chars.next();
            false
        }
        _ => false,
    };
    let mut value: i64 = 0;
    let mut any = false;
    for c in chars {
        let d = if radix == 10 {
            unicode_digit_value(c)?
        } else {
            match c.to_digit(radix) {
                Some(d) => d,
                None => match unicode_digit_value(c) {
                    Some(d) if d < radix => d,
                    _ => return None,
                },
            }
        } as i64;
        value = value * radix as i64 + d;
        if value > i32::MAX as i64 + 1 {
            return None;
        }
        any = true;
    }
    if !any {
        return None;
    }
    let value = if negative { -value } else { value };
    i32::try_from(value).ok()
}

/// Java `Long.parseLong(s, 16)` restricted to what `UUID.fromString` needs: optional sign, at least
/// one hex digit, `None` on overflow.
pub fn parse_hex_i64(s: &str) -> Option<i64> {
    let (negative, digits) = match s.as_bytes().first()? {
        b'-' => (true, &s[1..]),
        b'+' => (false, &s[1..]),
        _ => (false, s),
    };
    if digits.is_empty() {
        return None;
    }
    let mut v: i128 = 0;
    for c in digits.chars() {
        v = v * 16 + c.to_digit(16)? as i128;
        if v > i64::MAX as i128 + 1 {
            return None;
        }
    }
    let v = if negative { -v } else { v };
    i64::try_from(v).ok()
}

/// Kotlin `String.toFloatOrNull()` applied to strings that only contain digits, `.` and `-`
/// (which is all musikr ever feeds it): Java `Float.parseFloat` semantics.
pub fn to_float_or_null(s: &str) -> Option<f32> {
    if s.is_empty() || !s.chars().all(|c| c.is_ascii_digit() || c == '.' || c == '-') {
        return None;
    }
    // Java accepts an optional sign, digits with at most one '.', and at least one digit.
    let body = s.strip_prefix('-').unwrap_or(s);
    if body.is_empty() || body.contains('-') || body.matches('.').count() > 1 {
        return None;
    }
    if !body.chars().any(|c| c.is_ascii_digit()) {
        return None;
    }
    s.parse::<f32>().ok()
}

/// Lowercase like Kotlin's `String.lowercase()` (`toLowerCase(Locale.ROOT)`).
pub fn kotlin_lowercase(s: &str) -> String {
    s.to_lowercase()
}

/// Uppercase like Kotlin's `String.uppercase()` (`toUpperCase(Locale.ROOT)`).
pub fn kotlin_uppercase(s: &str) -> String {
    s.to_uppercase()
}

/// `substringBeforeLast(delim)`: the part before the last occurrence, or the whole string.
pub fn substring_before_last(s: &str, delim: char) -> &str {
    match s.rfind(delim) {
        Some(i) => &s[..i],
        None => s,
    }
}

/// `substringAfterLast(delim, missing)`.
pub fn substring_after_last<'a>(s: &'a str, delim: char, missing: &'a str) -> &'a str {
    match s.rfind(delim) {
        Some(i) => &s[i + delim.len_utf8()..],
        None => missing,
    }
}

/// Case-insensitive `contains` (Kotlin `contains(other, ignoreCase = true)`).
pub fn contains_ignore_case(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    let h: Vec<char> = haystack.chars().flat_map(fold_char).collect();
    let n: Vec<char> = needle.chars().flat_map(fold_char).collect();
    h.windows(n.len()).any(|w| w == n.as_slice())
}

/// Kotlin's ignoreCase char comparison: equal if uppercase or lowercase forms match.
fn fold_char(c: char) -> impl Iterator<Item = char> {
    let mut up = c.to_uppercase();
    let u = if up.len() == 1 { up.next().unwrap() } else { c };
    let mut low = u.to_lowercase();
    let l = if low.len() == 1 { low.next().unwrap() } else { u };
    std::iter::once(l)
}

/// `equals(other, ignoreCase = true)`.
pub fn equals_ignore_case(a: &str, b: &str) -> bool {
    let mut ai = a.chars().flat_map(fold_char);
    let mut bi = b.chars().flat_map(fold_char);
    loop {
        match (ai.next(), bi.next()) {
            (None, None) => return true,
            (Some(x), Some(y)) if x == y => continue,
            _ => return false,
        }
    }
}

/// `startsWith(prefix, ignoreCase = true)`.
pub fn starts_with_ignore_case(s: &str, prefix: &str) -> bool {
    let mut si = s.chars().flat_map(fold_char);
    for p in prefix.chars().flat_map(fold_char) {
        if si.next() != Some(p) {
            return false;
        }
    }
    true
}

/// Current time in milliseconds since the Unix epoch.
pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Ported from TagUtilTest.kt
    #[test]
    fn split_escaped_cases() {
        assert_eq!(split_escaped("a,b,c", |c| c == ','), ["a", "b", "c"]);
        assert_eq!(split_escaped("a\\,b,c", |c| c == ','), ["a,b", "c"]);
        assert_eq!(split_escaped("a , b, c ,  ", |c| c == ','), ["a ", " b", " c ", "  "]);
        assert_eq!(split_escaped("a \\, b, c ,  ", |c| c == ','), ["a , b", " c ", "  "]);
        assert_eq!(split_escaped("a,,b,", |c| c == ','), ["a", "", "b"]);
    }

    #[test]
    fn correct_whitespace_cases() {
        assert_eq!(
            correct_whitespace(" asymptotic self-improvement  ").as_deref(),
            Some("asymptotic self-improvement")
        );
        assert_eq!(correct_whitespace(""), None);
        assert_eq!(correct_whitespace("      "), None);
        assert_eq!(
            correct_whitespace_list(&[" asymptotic self-improvement  ", "  daemons never stop", "tcp phagocyte"]),
            ["asymptotic self-improvement", "daemons never stop", "tcp phagocyte"]
        );
        assert_eq!(correct_whitespace_list(&["      ", "", "  tcp phagocyte"]), ["tcp phagocyte"]);
        assert_eq!(correct_whitespace("\u{3000}x\u{a0}").as_deref(), Some("x"));
    }

    #[test]
    fn int_parsing() {
        assert_eq!(to_int_or_null("16"), Some(16));
        assert_eq!(to_int_or_null("+16"), Some(16));
        assert_eq!(to_int_or_null("-16"), Some(-16));
        assert_eq!(to_int_or_null("007"), Some(7));
        assert_eq!(to_int_or_null(""), None);
        assert_eq!(to_int_or_null("-"), None);
        assert_eq!(to_int_or_null("1a"), None);
        assert_eq!(to_int_or_null("2147483647"), Some(i32::MAX));
        assert_eq!(to_int_or_null("-2147483648"), Some(i32::MIN));
        assert_eq!(to_int_or_null("2147483648"), None);
        // Arabic-Indic digits are digits to Java's Character.digit
        assert_eq!(to_int_or_null("\u{0661}\u{0662}"), Some(12));
        assert_eq!(to_int_radix_or_null("a10b", 16), Some(0xA10B));
        assert_eq!(to_int_radix_or_null("A10B", 16), Some(0xA10B));
    }

    #[test]
    fn float_parsing() {
        assert_eq!(to_float_or_null("-5.5"), Some(-5.5));
        assert_eq!(to_float_or_null(".5"), Some(0.5));
        assert_eq!(to_float_or_null("5."), Some(5.0));
        assert_eq!(to_float_or_null("."), None);
        assert_eq!(to_float_or_null("-"), None);
        assert_eq!(to_float_or_null(""), None);
        assert_eq!(to_float_or_null("1.2.3"), None);
        assert_eq!(to_float_or_null("1-2"), None);
    }

    #[test]
    fn ignore_case() {
        assert!(starts_with_ignore_case("THE National", "the "));
        assert!(equals_ignore_case("Compilation", "compilation"));
        assert!(contains_ignore_case("My_Cover-Art", "cover"));
        assert!(!contains_ignore_case("abc", "abcd"));
    }
}
