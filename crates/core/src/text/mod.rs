//! Localizable text.
//!
//! View models never produce final UI strings for anything that is translated in the original
//! app. They produce [`Text`] values instead: a resource key from the original
//! `res/values/strings.xml` (e.g. `"lbl_songs"`, `"fmt_two"`) plus format arguments, which the
//! front end resolves with a [`Localizer`]. Names that come from the music library are carried as
//! [`Text::Raw`]. [`EnglishLocalizer`] resolves every key with the original English strings and is
//! what tests and the desktop build use.

mod strings_en;

use std::fmt::Write as _;

pub use strings_en::{PLURALS, STRINGS};

/// A piece of user-visible text.
#[derive(Clone, Debug, PartialEq)]
pub enum Text {
    /// Literal text (music names, paths, numbers already formatted).
    Raw(String),
    /// A string resource with Java-style format arguments (`getString(R.string.key, args...)`).
    Res {
        /// The resource name in `strings.xml`.
        key: &'static str,
        /// Format arguments.
        args: Vec<Arg>,
    },
    /// A plural resource (`getQuantityString(R.plurals.key, count, args...)`).
    Plural {
        /// The resource name in `strings.xml`.
        key: &'static str,
        /// The quantity selecting the plural form.
        count: i64,
        /// Format arguments (the original always passes the count itself).
        args: Vec<Arg>,
    },
}

/// A format argument of a [`Text`].
#[derive(Clone, Debug, PartialEq)]
pub enum Arg {
    /// An integer (`%d`).
    Int(i64),
    /// A float (`%f`, `%.1f`).
    Float(f64),
    /// Nested text (`%s`), resolved with the same localizer.
    Text(Text),
}

impl From<Text> for Arg {
    fn from(t: Text) -> Self {
        Arg::Text(t)
    }
}
impl From<&Text> for Arg {
    fn from(t: &Text) -> Self {
        Arg::Text(t.clone())
    }
}
impl From<String> for Arg {
    fn from(s: String) -> Self {
        Arg::Text(Text::Raw(s))
    }
}
impl From<&str> for Arg {
    fn from(s: &str) -> Self {
        Arg::Text(Text::Raw(s.to_owned()))
    }
}
macro_rules! int_arg {
    ($($t:ty),*) => {$(
        impl From<$t> for Arg {
            fn from(v: $t) -> Self {
                Arg::Int(v as i64)
            }
        }
    )*};
}
int_arg!(i32, i64, u32, u64, usize);
impl From<f32> for Arg {
    fn from(v: f32) -> Self {
        Arg::Float(v as f64)
    }
}
impl From<f64> for Arg {
    fn from(v: f64) -> Self {
        Arg::Float(v)
    }
}

impl From<String> for Text {
    fn from(s: String) -> Self {
        Text::Raw(s)
    }
}
impl From<&str> for Text {
    fn from(s: &str) -> Self {
        Text::Raw(s.to_owned())
    }
}

impl Text {
    /// A string resource without arguments.
    pub fn res(key: &'static str) -> Text {
        Text::Res { key, args: Vec::new() }
    }

    /// A string resource with arguments.
    pub fn fmt(key: &'static str, args: Vec<Arg>) -> Text {
        Text::Res { key, args }
    }

    /// A plural resource formatted with its count (`getPlural(R.plurals.key, count)`).
    pub fn plural(key: &'static str, count: usize) -> Text {
        Text::Plural { key, count: count as i64, args: vec![Arg::Int(count as i64)] }
    }

    /// Literal text.
    pub fn raw(s: impl Into<String>) -> Text {
        Text::Raw(s.into())
    }

    /// The empty literal.
    pub fn empty() -> Text {
        Text::Raw(String::new())
    }

    /// The resource key, if this is a resource.
    pub fn key(&self) -> Option<&'static str> {
        match self {
            Text::Raw(_) => None,
            Text::Res { key, .. } | Text::Plural { key, .. } => Some(key),
        }
    }

    /// Resolve to a string with a localizer. Missing keys resolve to the key itself.
    pub fn resolve(&self, l: &dyn Localizer) -> String {
        match self {
            Text::Raw(s) => s.clone(),
            Text::Res { key, args } => {
                let template = l.string(key).unwrap_or_else(|| (*key).to_owned());
                format_java(&template, &resolve_args(args, l))
            }
            Text::Plural { key, count, args } => {
                let template = l.plural(key, *count).unwrap_or_else(|| (*key).to_owned());
                format_java(&template, &resolve_args(args, l))
            }
        }
    }

    /// Resolve with the built-in English strings.
    pub fn english(&self) -> String {
        self.resolve(&EnglishLocalizer)
    }
}

/// A resolved format argument.
#[derive(Clone, Debug, PartialEq)]
pub enum FormatArg {
    /// An integer.
    Int(i64),
    /// A float.
    Float(f64),
    /// A string.
    Str(String),
}

fn resolve_args(args: &[Arg], l: &dyn Localizer) -> Vec<FormatArg> {
    args.iter()
        .map(|a| match a {
            Arg::Int(i) => FormatArg::Int(*i),
            Arg::Float(f) => FormatArg::Float(*f),
            Arg::Text(t) => FormatArg::Str(t.resolve(l)),
        })
        .collect()
}

/// Supplies translated strings (`Context.getString`).
pub trait Localizer: Send + Sync {
    /// The string resource `key`, as a Java format template.
    fn string(&self, key: &str) -> Option<String>;
    /// The plural resource `key` for `count`.
    fn plural(&self, key: &str, count: i64) -> Option<String>;
}

/// The original English strings (`res/values`).
#[derive(Clone, Copy, Debug, Default)]
pub struct EnglishLocalizer;

impl Localizer for EnglishLocalizer {
    fn string(&self, key: &str) -> Option<String> {
        english_string(key).map(str::to_owned)
    }

    fn plural(&self, key: &str, count: i64) -> Option<String> {
        let i = PLURALS.binary_search_by(|(k, _, _)| (*k).cmp(key)).ok()?;
        let (_, one, other) = PLURALS[i];
        Some(if count == 1 { one } else { other }.to_owned())
    }
}

/// Look up an English string by key.
pub fn english_string(key: &str) -> Option<&'static str> {
    STRINGS.binary_search_by(|(k, _)| (*k).cmp(key)).ok().map(|i| STRINGS[i].1)
}

/// Format a Java `String.format` template with the subset of conversions used by the app's
/// resources: `%s`, `%d`, `%f`/`%.Nf`, explicit indices (`%1$s`), `%%` and `%n`.
pub fn format_java(template: &str, args: &[FormatArg]) -> String {
    let mut out = String::with_capacity(template.len() + 16);
    let mut chars = template.chars().peekable();
    let mut next_implicit = 0usize;
    while let Some(c) = chars.next() {
        if c != '%' {
            out.push(c);
            continue;
        }
        // Parse: [index$][flags][width][.precision]conversion
        let mut spec = String::new();
        let conversion = loop {
            match chars.next() {
                Some(ch) if ch.is_ascii_alphabetic() || ch == '%' => break Some(ch),
                Some(ch) => spec.push(ch),
                None => break None,
            }
        };
        let Some(conversion) = conversion else {
            out.push('%');
            out.push_str(&spec);
            break;
        };
        match conversion {
            '%' => {
                out.push('%');
                continue;
            }
            'n' => {
                out.push('\n');
                continue;
            }
            _ => {}
        }
        let (index, rest) = match spec.split_once('$') {
            Some((i, rest)) => (i.parse::<usize>().ok().map(|i| i.saturating_sub(1)), rest.to_owned()),
            None => (None, spec.clone()),
        };
        let index = index.unwrap_or_else(|| {
            let i = next_implicit;
            next_implicit += 1;
            i
        });
        let precision = rest.split_once('.').and_then(|(_, p)| p.parse::<usize>().ok());
        let arg = args.get(index);
        match (conversion, arg) {
            ('d', Some(FormatArg::Int(i))) => {
                let _ = write!(out, "{i}");
            }
            ('d', Some(FormatArg::Float(f))) => {
                let _ = write!(out, "{}", *f as i64);
            }
            ('f', Some(FormatArg::Float(f))) => {
                out.push_str(&format_half_up(*f, precision.unwrap_or(6)));
            }
            ('f', Some(FormatArg::Int(i))) => {
                out.push_str(&format_half_up(*i as f64, precision.unwrap_or(6)));
            }
            (_, Some(FormatArg::Str(s))) => out.push_str(s),
            (_, Some(FormatArg::Int(i))) => {
                let _ = write!(out, "{i}");
            }
            (_, Some(FormatArg::Float(f))) => {
                let _ = write!(out, "{f}");
            }
            (_, None) => {}
        }
    }
    out
}

/// Format a float with `precision` decimals, rounding half up like Java's `Formatter`.
pub fn format_half_up(value: f64, precision: usize) -> String {
    if !value.is_finite() {
        return format!("{value}");
    }
    let negative = value < 0.0;
    // Near-exact decimal expansion; only the digit after `precision` decides the rounding.
    let long = format!("{:.*}", precision + 25, value.abs());
    let (int_part, frac) = long.split_once('.').unwrap_or((&long, ""));
    let mut digits: Vec<u8> = int_part.bytes().chain(frac.bytes().take(precision)).map(|b| b - b'0').collect();
    let round_up = frac.as_bytes().get(precision).is_some_and(|d| *d >= b'5');
    if round_up {
        let mut i = digits.len();
        loop {
            if i == 0 {
                digits.insert(0, 1);
                break;
            }
            i -= 1;
            if digits[i] == 9 {
                digits[i] = 0;
            } else {
                digits[i] += 1;
                break;
            }
        }
    }
    let int_len = digits.len() - precision;
    let mut out = String::new();
    let is_zero = digits.iter().all(|d| *d == 0);
    if negative && !is_zero {
        out.push('-');
    }
    for d in &digits[..int_len] {
        out.push((b'0' + d) as char);
    }
    if precision > 0 {
        out.push('.');
        for d in &digits[int_len..] {
            out.push((b'0' + d) as char);
        }
    }
    out
}

/// Join texts with the localized list separator (`concatLocalized`: chained `fmt_list`).
pub fn join_list(items: impl IntoIterator<Item = Text>) -> Text {
    let mut it = items.into_iter();
    let Some(first) = it.next() else { return Text::empty() };
    it.fold(first, |acc, next| Text::fmt("fmt_list", vec![acc.into(), next.into()]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn java_format() {
        let s = |v: &str| FormatArg::Str(v.into());
        assert_eq!(format_java("%1$s, %2$s", &[s("a"), s("b")]), "a, b");
        assert_eq!(format_java("%d songs", &[FormatArg::Int(3)]), "3 songs");
        assert_eq!(format_java("+%.1f dB", &[FormatArg::Float(1.25)]), "+1.3 dB");
        assert_eq!(format_half_up(-0.04, 1), "0.0");
        assert_eq!(format_half_up(9.96, 1), "10.0");
        assert_eq!(format_half_up(2.0, 0), "2");
        assert_eq!(format_java("%s - %s", &[s("x"), s("y")]), "x - y");
        assert_eq!(format_java("100%%", &[]), "100%");
    }

    #[test]
    fn english() {
        assert_eq!(Text::res("lbl_songs").english(), "Songs");
        assert_eq!(Text::plural("fmt_song_count", 1).english(), "1 song");
        assert_eq!(Text::plural("fmt_song_count", 4).english(), "4 songs");
        let list = join_list(["a", "b", "c"].into_iter().map(Text::from));
        assert_eq!(list.english(), "a, b, c");
        assert_eq!(
            Text::fmt("fmt_two", vec!["x".into(), Text::plural("fmt_album_count", 2).into()]).english(),
            "x • 2 albums"
        );
    }
}
