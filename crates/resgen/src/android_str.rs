//! Android string resource decoding and `java.util.Formatter` placeholder conversion.

use std::collections::BTreeSet;

/// Collect the character content of a `<string>`/`<item>` element: entities are already decoded
/// by the XML parser; inline markup (`<xliff:g>`, `<b>`, ...) is dropped but its text is kept.
pub fn raw_text(node: roxmltree::Node) -> String {
    let mut out = String::new();
    for d in node.descendants() {
        if d.is_text() {
            out.push_str(d.text().unwrap_or(""));
        }
    }
    out
}

/// If the raw value is a resource reference like `@string/foo`, return `foo`.
pub fn string_reference(raw: &str) -> Option<&str> {
    raw.trim().strip_prefix("@string/").filter(|r| !r.is_empty() && !r.contains(char::is_whitespace))
}

/// Decode an Android string value the way aapt2 does: `"` toggles a quoted section (whitespace
/// kept verbatim, the quotes themselves dropped); outside quotes runs of whitespace collapse to a
/// single space and leading/trailing whitespace is trimmed; backslash escapes are resolved.
pub fn decode(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut quoted = false;
    let mut pending_space = false;
    let mut chars = raw.chars().peekable();
    // Escaped characters and quoted whitespace are never trimmed; track that.
    let push = |out: &mut String, pending: &mut bool, c: char| {
        if *pending {
            out.push(' ');
            *pending = false;
        }
        out.push(c);
    };
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                let Some(e) = chars.next() else { break };
                match e {
                    'n' => push(&mut out, &mut pending_space, '\n'),
                    't' => push(&mut out, &mut pending_space, '\t'),
                    'u' => {
                        let hex: String = (0..4).filter_map(|_| chars.next_if(|c| c.is_ascii_hexdigit())).collect();
                        let mut cp = u32::from_str_radix(&hex, 16).unwrap_or(0xFFFD);
                        if (0xD800..0xDC00).contains(&cp) {
                            // Surrogate pair written as two \u escapes.
                            let mut look = chars.clone();
                            if look.next() == Some('\\') && look.next() == Some('u') {
                                let lo: String = (0..4).filter_map(|_| look.next_if(|c| c.is_ascii_hexdigit())).collect();
                                if let Ok(lo) = u32::from_str_radix(&lo, 16)
                                    && (0xDC00..0xE000).contains(&lo)
                                {
                                    cp = 0x10000 + ((cp - 0xD800) << 10) + (lo - 0xDC00);
                                    chars = look;
                                }
                            }
                        }
                        push(&mut out, &mut pending_space, char::from_u32(cp).unwrap_or('\u{FFFD}'));
                    }
                    // \' \" \@ \? \\ \# and anything else: the character itself.
                    other => push(&mut out, &mut pending_space, other),
                }
            }
            '"' => quoted = !quoted,
            c if c.is_whitespace() && !quoted => {
                if !out.is_empty() {
                    pending_space = true;
                }
            }
            c => push(&mut out, &mut pending_space, c),
        }
    }
    out
}

/// A piece of a converted format string.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Tok {
    Lit(String),
    /// 0-based argument index.
    Arg(usize),
}

/// Parse a `%` conversion starting right after the `%` at `s`. Returns (explicit index, length).
fn parse_spec(s: &str) -> Option<(Option<usize>, usize)> {
    let b = s.as_bytes();
    let mut i = 0;
    let mut index = None;
    let digits = b.iter().take_while(|c| c.is_ascii_digit()).count();
    if digits > 0 && b.get(digits) == Some(&b'$') {
        index = Some(s[..digits].parse::<usize>().ok()?.checked_sub(1)?);
        i = digits + 1;
    }
    while i < b.len() && b"-#+ 0,(<".contains(&b[i]) {
        i += 1;
    }
    while i < b.len() && b[i].is_ascii_digit() {
        i += 1;
    }
    if i < b.len() && b[i] == b'.' {
        i += 1;
        let p = b[i..].iter().take_while(|c| c.is_ascii_digit()).count();
        if p == 0 {
            return None;
        }
        i += p;
    }
    let conv = *b.get(i)?;
    if b"sSdfxXoeEgGcCbBhHaA".contains(&conv) { Some((index, i + 1)) } else { None }
}

/// Whether a decoded string contains at least one Java format placeholder.
pub fn has_placeholders(s: &str) -> bool {
    let mut rest = s;
    while let Some(p) = rest.find('%') {
        let after = &rest[p + 1..];
        if let Some(escaped) = after.strip_prefix('%') {
            rest = escaped;
            continue;
        }
        if parse_spec(after).is_some() {
            return true;
        }
        rest = after;
    }
    false
}

/// Convert a decoded Android string into tokens. When `formatted` is false the string is taken
/// literally (Android does not process `%%` in strings used without format arguments).
pub fn tokenize(s: &str, formatted: bool) -> Vec<Tok> {
    let mut toks = Vec::new();
    let mut lit = String::new();
    if !formatted {
        if !s.is_empty() {
            toks.push(Tok::Lit(s.to_owned()));
        }
        return toks;
    }
    let mut seq = 0;
    let mut i = 0;
    while i < s.len() {
        let c = s[i..].chars().next().unwrap();
        if c == '%' {
            let after = &s[i + 1..];
            if after.starts_with('%') {
                lit.push('%');
                i += 2;
                continue;
            }
            if let Some((index, len)) = parse_spec(after) {
                let idx = index.unwrap_or_else(|| {
                    seq += 1;
                    seq - 1
                });
                if !lit.is_empty() {
                    toks.push(Tok::Lit(std::mem::take(&mut lit)));
                }
                toks.push(Tok::Arg(idx));
                i += 1 + len;
                continue;
            }
        }
        lit.push(c);
        i += c.len_utf8();
    }
    if !lit.is_empty() {
        toks.push(Tok::Lit(lit));
    }
    toks
}

pub fn arg_set(toks: &[Tok]) -> BTreeSet<usize> {
    toks.iter().filter_map(|t| if let Tok::Arg(i) = t { Some(*i) } else { None }).collect()
}

/// Render tokens as a Slint `@tr` format string (`{0}`, `{n}`, braces doubled).
/// With `plural`, argument 0 is the plural count and becomes `{n}`.
pub fn to_tr_format(toks: &[Tok], plural: bool) -> String {
    let mut out = String::new();
    for t in toks {
        match t {
            Tok::Lit(l) => {
                for c in l.chars() {
                    match c {
                        '{' => out.push_str("{{"),
                        '}' => out.push_str("}}"),
                        c => out.push(c),
                    }
                }
            }
            Tok::Arg(0) if plural => out.push_str("{n}"),
            Tok::Arg(i) => out.push_str(&format!("{{{i}}}")),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decoding() {
        assert_eq!(decode("  Donate to Auxio\\'s  dev "), "Donate to Auxio's dev");
        assert_eq!(decode("a \\\"b\\\" c"), "a \"b\" c");
        assert_eq!(decode("\"  keep   this  \""), "  keep   this  ");
        assert_eq!(decode("\n   Starts now.\n   \\n\\nWARNING: x.\n  "), "Starts now. \n\nWARNING: x.");
        assert_eq!(decode("back\\\\slash \\@ \\? \\t"), "back\\slash @ ? \t");
        assert_eq!(decode("\\u2026 \\uD83D\\uDE00"), "\u{2026} \u{1F600}");
    }

    #[test]
    fn placeholders() {
        let t = tokenize("%1$s • %2$s", true);
        assert_eq!(to_tr_format(&t, false), "{0} • {1}");
        assert_eq!(to_tr_format(&tokenize("%s - %s", true), false), "{0} - {1}");
        assert_eq!(to_tr_format(&tokenize("+%.1f dB {x} 100%%", true), false), "+{0} dB {{x}} 100%");
        assert_eq!(to_tr_format(&tokenize("%d songs", true), true), "{n} songs");
        assert_eq!(to_tr_format(&tokenize("%1$d songs", true), true), "{n} songs");
        assert_eq!(to_tr_format(&tokenize("100%% {a}", false), false), "100%% {{a}}");
        assert_eq!(to_tr_format(&tokenize("(%2$d/%1$d)", true), false), "({1}/{0})");
        assert!(!has_placeholders("100%% sure"));
        assert!(has_placeholders("Disc %d"));
    }
}
