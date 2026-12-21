//! Turning resource text into typed values (`Res_value`), following
//! `ResourceUtils` in aapt2 and `ResTable::stringToFloat`/`stringToInt` in the
//! platform: references, colors, booleans, integers, floats, dimensions,
//! fractions, enum and flag symbols, and the escaping rules of `<string>`.

use anyhow::{bail, Context, Result};

// Res_value data types.
pub const TYPE_NULL: u8 = 0x00;
pub const TYPE_REFERENCE: u8 = 0x01;
pub const TYPE_ATTRIBUTE: u8 = 0x02;
pub const TYPE_STRING: u8 = 0x03;
pub const TYPE_FLOAT: u8 = 0x04;
pub const TYPE_DIMENSION: u8 = 0x05;
pub const TYPE_FRACTION: u8 = 0x06;
pub const TYPE_INT_DEC: u8 = 0x10;
pub const TYPE_INT_HEX: u8 = 0x11;
pub const TYPE_INT_BOOLEAN: u8 = 0x12;
pub const TYPE_INT_COLOR_ARGB8: u8 = 0x1c;
pub const TYPE_INT_COLOR_RGB8: u8 = 0x1d;
pub const TYPE_INT_COLOR_ARGB4: u8 = 0x1e;
pub const TYPE_INT_COLOR_RGB4: u8 = 0x1f;

// ResTable_map attribute format bits.
pub const FMT_ANY: u32 = 0x0000_ffff;
pub const FMT_REFERENCE: u32 = 1 << 0;
pub const FMT_STRING: u32 = 1 << 1;
pub const FMT_INTEGER: u32 = 1 << 2;
pub const FMT_BOOLEAN: u32 = 1 << 3;
pub const FMT_COLOR: u32 = 1 << 4;
pub const FMT_FLOAT: u32 = 1 << 5;
pub const FMT_DIMENSION: u32 = 1 << 6;
pub const FMT_FRACTION: u32 = 1 << 7;
pub const FMT_ENUM: u32 = 1 << 16;
pub const FMT_FLAGS: u32 = 1 << 17;

/// An attribute's definition: accepted formats, and its enum or flag symbols.
#[derive(Clone, Debug, Default)]
pub struct AttrDef {
    pub format: u32,
    pub symbols: Vec<(String, u32)>,
}

/// A compiled value.
#[derive(Clone, Debug, PartialEq)]
pub enum Item {
    /// Any value that is just a data type and 32 bits of data.
    Prim(u8, u32),
    /// A string, placed in the string pool of whatever holds the value.
    Str(String),
}

impl Item {
    pub const NULL: Item = Item::Prim(TYPE_REFERENCE, 0);
}

/// A reference as written: `@[+][package:]type/name` or `?[package:][type/]name`.
#[derive(Debug, PartialEq)]
pub struct RefName<'a> {
    pub package: Option<&'a str>,
    pub ty: &'a str,
    pub name: &'a str,
    pub is_attr: bool,
    pub create: bool,
}

/// Parses reference syntax (not `@null`/`@empty`).
pub fn parse_ref(s: &str) -> Option<RefName<'_>> {
    let s = s.trim();
    let (is_attr, rest) = match s.strip_prefix('@') {
        Some(r) => (false, r),
        None => (true, s.strip_prefix('?')?),
    };
    let (create, rest) = match rest.strip_prefix('+') {
        Some(r) if !is_attr => (true, r),
        _ => (false, rest),
    };
    let rest = rest.strip_prefix('*').unwrap_or(rest);
    let (package, rest) = match rest.split_once(':') {
        Some((p, r)) => (Some(p), r),
        None => (None, rest),
    };
    let (ty, name) = match rest.split_once('/') {
        Some((t, n)) => (t, n),
        None if is_attr => ("attr", rest),
        None => return None,
    };
    if name.is_empty() || ty.is_empty() || (is_attr && ty != "attr") {
        return None;
    }
    Some(RefName { package: package.filter(|p| !p.is_empty()), ty, name, is_attr, create })
}

/// Looks up resource IDs for references.
pub trait Resolve {
    fn resolve(&self, r: &RefName<'_>) -> Result<u32>;
    /// The definition of the attribute with this ID (ours or the platform's).
    fn attr_def(&self, id: u32) -> Option<AttrDef>;
}

/// `@null`, `@empty`, or a reference; `None` if the text is not one of those.
pub fn try_reference(s: &str, r: &dyn Resolve) -> Result<Option<Item>> {
    match s.trim() {
        "@null" => return Ok(Some(Item::NULL)),
        "@empty" => return Ok(Some(Item::Prim(TYPE_NULL, 1))),
        _ => {}
    }
    let Some(name) = parse_ref(s) else { return Ok(None) };
    let id = r.resolve(&name)?;
    Ok(Some(Item::Prim(if name.is_attr { TYPE_ATTRIBUTE } else { TYPE_REFERENCE }, id)))
}

pub fn parse_color(s: &str) -> Option<Item> {
    let h = s.trim().strip_prefix('#')?;
    if !h.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let v = u32::from_str_radix(h, 16).ok()?;
    let nib = |shift: u32| (v >> shift) & 0xf;
    let (ty, argb) = match h.len() {
        // Each 4-bit digit d stands for the byte 0xdd.
        3 => (TYPE_INT_COLOR_RGB4, 0xff00_0000 | ((nib(8) * 0x11) << 16) | ((nib(4) * 0x11) << 8) | (nib(0) * 0x11)),
        4 => (TYPE_INT_COLOR_ARGB4, ((nib(12) * 0x11) << 24) | ((nib(8) * 0x11) << 16) | ((nib(4) * 0x11) << 8) | (nib(0) * 0x11)),
        6 => (TYPE_INT_COLOR_RGB8, 0xff00_0000 | v),
        8 => (TYPE_INT_COLOR_ARGB8, v),
        _ => return None,
    };
    Some(Item::Prim(ty, argb))
}

pub fn parse_bool(s: &str) -> Option<Item> {
    match s.trim() {
        "true" | "TRUE" | "True" => Some(Item::Prim(TYPE_INT_BOOLEAN, 0xffff_ffff)),
        "false" | "FALSE" | "False" => Some(Item::Prim(TYPE_INT_BOOLEAN, 0)),
        _ => None,
    }
}

/// `ResTable::stringToInt`: decimal (32-bit signed) or `0x` hex (32-bit).
pub fn parse_int(s: &str) -> Option<Item> {
    let s = s.trim();
    if let Some(h) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        if h.is_empty() || !h.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        return u32::from_str_radix(h, 16).ok().map(|v| Item::Prim(TYPE_INT_HEX, v));
    }
    let digits = s.strip_prefix('-').unwrap_or(s);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse::<i32>().ok().map(|v| Item::Prim(TYPE_INT_DEC, v as u32))
}

const COMPLEX_UNITS: [(&str, u32, bool); 9] = [
    ("px", 0, false),
    ("dip", 1, false),
    ("dp", 1, false),
    ("sp", 2, false),
    ("pt", 3, false),
    ("in", 4, false),
    ("mm", 5, false),
    ("%p", 1, true),
    ("%", 0, true),
];

/// `ResTable::stringToFloat`: a float, or a dimension/fraction with its unit,
/// in the "complex" encoding (24-bit mantissa, radix, unit).
pub fn parse_float(s: &str) -> Option<Item> {
    let s = s.trim();
    let num_len = s.bytes().take_while(|b| b.is_ascii_digit() || matches!(b, b'.' | b'-' | b'+' | b'e' | b'E')).count();
    let (num, unit) = s.split_at(num_len);
    // `e` may belong to a unit only if no exponent digits follow; units here never start with e.
    let f: f32 = num.parse().ok()?;
    if !f.is_finite() {
        return None;
    }
    // The unit must follow the number directly ("12 dp" is rejected, as by aapt2).
    let unit = unit.trim_end();
    if unit.starts_with(char::is_whitespace) {
        return None;
    }
    if unit.is_empty() {
        return Some(Item::Prim(TYPE_FLOAT, f.to_bits()));
    }
    let &(_, code, fraction) = COMPLEX_UNITS.iter().find(|(u, _, _)| *u == unit)?;
    let f = if fraction { f / 100.0 } else { f };
    let neg = f < 0.0;
    let f = f.abs();
    // Same float arithmetic as the C++ original: (uint64_t)(f * (1 << 23) + .5f).
    let bits = (f * (1u32 << 23) as f32 + 0.5f32) as u64;
    let (radix, shift) = if bits & 0x7f_ffff == 0 {
        (0, 23)
    } else if bits & 0xffff_ffff_ff80_0000 == 0 {
        (3, 0)
    } else if bits & 0xffff_ffff_8000_0000 == 0 {
        (2, 8)
    } else if bits & 0xffff_ff80_0000_0000 == 0 {
        (1, 16)
    } else {
        (0, 23)
    };
    let mut mantissa = ((bits >> shift) & 0xff_ffff) as u32;
    if neg {
        mantissa = mantissa.wrapping_neg() & 0xff_ffff;
    }
    let data = (mantissa << 8) | (radix << 4) | code;
    Some(Item::Prim(if fraction { TYPE_FRACTION } else { TYPE_DIMENSION }, data))
}

fn format_of(item: &Item) -> u32 {
    match item {
        Item::Prim(TYPE_FLOAT, _) => FMT_FLOAT,
        Item::Prim(TYPE_DIMENSION, _) => FMT_DIMENSION,
        Item::Prim(TYPE_FRACTION, _) => FMT_FRACTION,
        _ => 0,
    }
}

/// `ResourceUtils::TryParseItemForAttribute` (by format mask): null/empty,
/// references, then color, boolean, integer, float/dimension/fraction.
pub fn parse_for_format(s: &str, format: u32, r: &dyn Resolve) -> Result<Option<Item>> {
    if let Some(item) = try_reference(s, r)? {
        return Ok(Some(item));
    }
    if format & FMT_COLOR != 0
        && let Some(i) = parse_color(s)
    {
        return Ok(Some(i));
    }
    if format & FMT_BOOLEAN != 0
        && let Some(i) = parse_bool(s)
    {
        return Ok(Some(i));
    }
    if format & FMT_INTEGER != 0
        && let Some(i) = parse_int(s)
    {
        return Ok(Some(i));
    }
    if format & (FMT_FLOAT | FMT_DIMENSION | FMT_FRACTION) != 0
        && let Some(i) = parse_float(s)
        && format & format_of(&i) != 0
    {
        return Ok(Some(i));
    }
    Ok(None)
}

/// `ResourceUtils::ParseItemForAttribute`, then the string fallback: the value
/// of an attribute in a style or an XML file.
pub fn parse_for_attr(s: &str, def: &AttrDef, r: &dyn Resolve) -> Result<Item> {
    if let Some(i) = parse_for_format(s, def.format, r)? {
        return Ok(i);
    }
    let t = s.trim();
    if def.format & FMT_ENUM != 0
        && let Some((_, v)) = def.symbols.iter().find(|(n, _)| n == t)
    {
        return Ok(Item::Prim(TYPE_INT_DEC, *v));
    }
    if def.format & FMT_FLAGS != 0 {
        let mut v = 0u32;
        let mut ok = !t.is_empty();
        for part in t.split('|') {
            match def.symbols.iter().find(|(n, _)| n == part.trim()) {
                Some((_, f)) => v |= f,
                None => ok = false,
            }
        }
        if ok {
            return Ok(Item::Prim(TYPE_INT_HEX, v));
        }
    }
    if def.format & FMT_STRING != 0 {
        return Ok(Item::Str(s.to_string()));
    }
    bail!("`{s}` is not a valid value here (format 0x{:x})", def.format)
}

/// The text of a `<string>` (or a style item) as `aapt2` flattens it: runs of
/// whitespace become one space, leading and trailing whitespace is dropped,
/// `"..."` keeps whitespace as written, and backslash escapes are decoded.
pub fn flatten_text(s: &str) -> Result<String> {
    let mut out = String::new();
    let mut quoted = false;
    let mut pending_space = false;
    let mut chars = s.chars();
    let push = |out: &mut String, pending: &mut bool, c: char| {
        if *pending && !out.is_empty() {
            out.push(' ');
        }
        *pending = false;
        out.push(c);
    };
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                quoted = !quoted;
                // Whitespace before an opening quote still separates words.
                if pending_space && !out.is_empty() {
                    out.push(' ');
                }
                pending_space = false;
            }
            '\\' => {
                let e = chars.next().context("string ends with a lone backslash")?;
                let ch = match e {
                    't' => '\t',
                    'n' => '\n',
                    'u' => {
                        let hex: String = chars.by_ref().take(4).collect();
                        let v = u32::from_str_radix(&hex, 16).with_context(|| format!("bad \\u escape `\\u{hex}`"))?;
                        char::from_u32(v).context("\\u escape is not a character")?
                    }
                    other => other,
                };
                push(&mut out, &mut pending_space, ch);
            }
            c if !quoted && c.is_whitespace() => pending_space = true,
            c => push(&mut out, &mut pending_space, c),
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colors() {
        assert_eq!(parse_color("#37618e"), Some(Item::Prim(TYPE_INT_COLOR_RGB8, 0xff37618e)));
        assert_eq!(parse_color("#80000000"), Some(Item::Prim(TYPE_INT_COLOR_ARGB8, 0x80000000)));
        assert_eq!(parse_color("#f0a"), Some(Item::Prim(TYPE_INT_COLOR_RGB4, 0xffff00aa)));
        assert_eq!(parse_color("#8f0a"), Some(Item::Prim(TYPE_INT_COLOR_ARGB4, 0x88ff00aa)));
        assert_eq!(parse_color("#12345"), None);
    }

    #[test]
    fn dimensions_match_aapt2() {
        // Values checked against aapt2's output for the same text.
        assert_eq!(parse_float("14sp"), Some(Item::Prim(TYPE_DIMENSION, 0x0000_0e02)));
        assert_eq!(parse_float("16dp"), Some(Item::Prim(TYPE_DIMENSION, 0x0000_1001)));
        assert_eq!(parse_float("0dp"), Some(Item::Prim(TYPE_DIMENSION, 0x0000_0001)));
        assert_eq!(parse_float("0.275"), Some(Item::Prim(TYPE_FLOAT, 0.275f32.to_bits())));
        assert_eq!(parse_float("-1.5dp"), Some(Item::Prim(TYPE_DIMENSION, 0xff40_0021)));
        assert_eq!(parse_float("50%"), Some(Item::Prim(TYPE_FRACTION, 0x4000_0030)));
        assert_eq!(parse_float("12 dp"), None);
        assert_eq!(parse_float(" 12dp "), Some(Item::Prim(TYPE_DIMENSION, 0x0000_0c01)));
        assert_eq!(parse_float("dp"), None);
        assert_eq!(parse_float("3furlongs"), None);
    }

    #[test]
    fn ints() {
        assert_eq!(parse_int("-1"), Some(Item::Prim(TYPE_INT_DEC, 0xffff_ffff)));
        assert_eq!(parse_int("0x30"), Some(Item::Prim(TYPE_INT_HEX, 0x30)));
        assert_eq!(parse_int("1.5"), None);
    }

    #[test]
    fn refs() {
        let r = parse_ref("@android:style/Theme.Material").unwrap();
        assert_eq!((r.package, r.ty, r.name, r.is_attr), (Some("android"), "style", "Theme.Material", false));
        let r = parse_ref("?android:attr/colorAccent").unwrap();
        assert_eq!((r.package, r.ty, r.name, r.is_attr), (Some("android"), "attr", "colorAccent", true));
        let r = parse_ref("?colorSurface").unwrap();
        assert_eq!((r.package, r.ty, r.name), (None, "attr", "colorSurface"));
        assert!(parse_ref("@+id/widget_cover").unwrap().create);
        assert_eq!(parse_ref("hello"), None);
    }

    #[test]
    fn string_flattening() {
        assert_eq!(flatten_text("  Hello\n      world  ").unwrap(), "Hello world");
        assert_eq!(flatten_text("a \\n\\nb").unwrap(), "a \n\nb");
        assert_eq!(flatten_text("\"  kept  \"").unwrap(), "  kept  ");
        assert_eq!(flatten_text("It\\'s \\u00e9").unwrap(), "It's é");
        assert_eq!(flatten_text("don't").unwrap(), "don't");
    }
}
