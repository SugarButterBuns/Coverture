//! Tag-level value types and parsing: dates, discs, release types, ReplayGain, names, separators,
//! and the format-specific field extraction (`TagFields.kt`, `TagParser.kt`, `ID3.kt`,
//! `Vorbis.kt`).

mod date;
pub mod fields;
pub mod id3;
mod name;

pub use date::{Date, DateRange};
pub use fields::{ParsedTags, parse_tags};
pub use name::{Name, Naming, Placeholder, Token, TokenType, is_unicode_punctuation, set_collation_locale};

use crate::util::{correct_whitespace_list, equals_ignore_case, split_escaped};

/// A disc number with an optional disc subtitle (`Disc.kt`).
///
/// Equality, hashing and ordering consider only the number, so discs with differing subtitles
/// group together.
#[derive(Clone, Debug)]
pub struct Disc {
    /// The disc number.
    pub number: i32,
    /// The disc subtitle (`TSST` / `DISCSUBTITLE`), if any.
    pub name: Option<String>,
}

impl PartialEq for Disc {
    fn eq(&self, other: &Self) -> bool {
        self.number == other.number
    }
}
impl Eq for Disc {}
impl std::hash::Hash for Disc {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.number.hash(state)
    }
}
impl PartialOrd for Disc {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for Disc {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.number.cmp(&other.number)
    }
}

/// A refinement of a release type: what kind of performance it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Refinement {
    /// A live performance.
    Live,
    /// A remix.
    Remix,
}

/// The kind of release an album is (MusicBrainz release group types, `ReleaseType.kt`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ReleaseType {
    /// A plain album.
    Album(Option<Refinement>),
    /// An EP.
    Ep(Option<Refinement>),
    /// A single.
    Single(Option<Refinement>),
    /// A compilation.
    Compilation(Option<Refinement>),
    /// A soundtrack.
    Soundtrack,
    /// A (DJ) mix.
    Mix,
    /// A mixtape.
    Mixtape,
    /// A demo.
    Demo,
}

impl Default for ReleaseType {
    fn default() -> Self {
        ReleaseType::Album(None)
    }
}

impl ReleaseType {
    /// The refinement, if any.
    pub fn refinement(&self) -> Option<Refinement> {
        match self {
            ReleaseType::Album(r)
            | ReleaseType::Ep(r)
            | ReleaseType::Single(r)
            | ReleaseType::Compilation(r) => *r,
            _ => None,
        }
    }

    /// Parse MusicBrainz release type values (`ReleaseType.parse`). `None` if `types` is empty.
    pub fn parse<S: AsRef<str>>(types: &[S]) -> Option<ReleaseType> {
        let primary = types.first()?.as_ref();
        Some(if equals_ignore_case(primary, "album") {
            parse_secondary(types, 1, ReleaseType::Album)
        } else if equals_ignore_case(primary, "ep") {
            parse_secondary(types, 1, ReleaseType::Ep)
        } else if equals_ignore_case(primary, "single") {
            parse_secondary(types, 1, ReleaseType::Single)
        } else {
            parse_secondary(types, 0, ReleaseType::Album)
        })
    }
}

fn parse_secondary<S: AsRef<str>>(
    types: &[S],
    index: usize,
    convert: fn(Option<Refinement>) -> ReleaseType,
) -> ReleaseType {
    let secondary = types.get(index).map(|s| s.as_ref());
    if secondary.is_some_and(|s| equals_ignore_case(s, "compilation")) {
        parse_secondary_impl(types.get(index + 1).map(|s| s.as_ref()), ReleaseType::Compilation)
    } else {
        parse_secondary_impl(secondary, convert)
    }
}

fn parse_secondary_impl(
    ty: Option<&str>,
    convert: fn(Option<Refinement>) -> ReleaseType,
) -> ReleaseType {
    let is = |s: &str| ty.is_some_and(|t| equals_ignore_case(t, s));
    if is("soundtrack") {
        ReleaseType::Soundtrack
    } else if is("mixtape/street") {
        ReleaseType::Mixtape
    } else if is("dj-mix") {
        ReleaseType::Mix
    } else if is("live") {
        convert(Some(Refinement::Live))
    } else if is("remix") {
        convert(Some(Refinement::Remix))
    } else if is("demo") {
        ReleaseType::Demo
    } else {
        convert(None)
    }
}

/// The ReplayGain adjustment (in dB) to apply during playback.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct ReplayGainAdjustment {
    /// Track gain, if available.
    pub track: Option<f32>,
    /// Album gain, if available.
    pub album: Option<f32>,
}

/// User-configured separators for splitting multi-value tags (`Separators.kt`).
///
/// Built from the separators setting string (any of `,;/+&`); an empty string disables splitting.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Default)]
pub struct Separators {
    chars: Vec<char>,
}

impl Separators {
    /// The comma separator.
    pub const COMMA: char = ',';
    /// The semicolon separator.
    pub const SEMICOLON: char = ';';
    /// The slash separator.
    pub const SLASH: char = '/';
    /// The plus separator.
    pub const PLUS: char = '+';
    /// The ampersand separator.
    pub const AND: char = '&';

    /// From the setting string (each character is a separator).
    pub fn from(chars: &str) -> Self {
        let mut v: Vec<char> = Vec::new();
        for c in chars.chars() {
            if !v.contains(&c) {
                v.push(c);
            }
        }
        Separators { chars: v }
    }

    /// No splitting.
    pub fn none() -> Self {
        Separators::default()
    }

    /// The separator characters.
    pub fn chars(&self) -> &[char] {
        &self.chars
    }

    /// Split a tag value list: only a single value is split (honouring `\`-escapes, trimming
    /// and dropping blanks); lists of several values are returned unchanged.
    pub fn split<S: AsRef<str>>(&self, strings: &[S]) -> Vec<String> {
        if !self.chars.is_empty() && strings.len() == 1 {
            let parts = split_escaped(strings[0].as_ref(), |c| self.chars.contains(&c));
            correct_whitespace_list(&parts)
        } else {
            strings.iter().map(|s| s.as_ref().to_owned()).collect()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disc() {
        let a = Disc { number: 0, name: Some("z subtitle".into()) };
        let b = Disc { number: 0, name: Some("a subtitle".into()) };
        assert_eq!(a, b);
        assert!(Disc { number: 0, name: None } < Disc { number: 1, name: None });
        assert!(Disc { number: 0, name: Some("z".into()) } < Disc { number: 1, name: Some("a".into()) });
    }

    // Ported from ReleaseTypeTest.kt
    #[test]
    fn release_types() {
        use ReleaseType::*;
        use Refinement::*;
        let p = |v: &[&str]| ReleaseType::parse(v);
        assert_eq!(p(&["album"]), Some(Album(None)));
        assert_eq!(p(&["ep"]), Some(Ep(None)));
        assert_eq!(p(&["single"]), Some(Single(None)));
        assert_eq!(p(&["album", "compilation"]), Some(Compilation(None)));
        assert_eq!(p(&["album", "soundtrack"]), Some(Soundtrack));
        assert_eq!(p(&["album", "dj-mix"]), Some(Mix));
        assert_eq!(p(&["album", "mixtape/street"]), Some(Mixtape));
        assert_eq!(p(&["album", "demo"]), Some(Demo));
        assert_eq!(p(&["album", "live"]), Some(Album(Some(Live))));
        assert_eq!(p(&["album", "remix"]), Some(Album(Some(Remix))));
        assert_eq!(p(&["ep", "live"]), Some(Ep(Some(Live))));
        assert_eq!(p(&["ep", "remix"]), Some(Ep(Some(Remix))));
        assert_eq!(p(&["single", "live"]), Some(Single(Some(Live))));
        assert_eq!(p(&["single", "remix"]), Some(Single(Some(Remix))));
        assert_eq!(p(&["album", "compilation", "live"]), Some(Compilation(Some(Live))));
        assert_eq!(p(&["album", "compilation", "remix"]), Some(Compilation(Some(Remix))));
        assert_eq!(p(&["compilation"]), Some(Compilation(None)));
        assert_eq!(p(&["soundtrack"]), Some(Soundtrack));
        assert_eq!(p(&["dj-mix"]), Some(Mix));
        assert_eq!(p(&["mixtape/street"]), Some(Mixtape));
        assert_eq!(p(&["live"]), Some(Album(Some(Live))));
        assert_eq!(p(&["remix"]), Some(Album(Some(Remix))));
        assert_eq!(p(&["ALBUM", "Compilation"]), Some(Compilation(None)));
        assert_eq!(p::<>(&[]), None);
    }

    // Ported from SeparatorsTest.kt
    #[test]
    fn separators() {
        assert_eq!(Separators::from(",").split(&["a,b,c"]), ["a", "b", "c"]);
        assert_eq!(Separators::from(",").split(&["a,b", "c", "d"]), ["a,b", "c", "d"]);
        assert_eq!(Separators::from(",;/+&").split(&["a,b;c/d+e&f"]), ["a", "b", "c", "d", "e", "f"]);
        assert_eq!(Separators::from(",;/+&").split(&["a,b;c/d", "e&f"]), ["a,b;c/d", "e&f"]);
        assert_eq!(Separators::from("").split(&["a,b"]), ["a,b"]);
        assert_eq!(Separators::from(";").split(&[" a ;  ; b\\;c "]), ["a", "b;c"]);
    }
}
