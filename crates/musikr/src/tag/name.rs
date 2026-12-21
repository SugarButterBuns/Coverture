//! Names of music items and their "intelligent" sort semantics (`Name.kt`, `Naming.kt`).

use std::cmp::Ordering;
use std::fmt;
use std::hash::{Hash, Hasher};
use std::sync::{Arc, LazyLock, RwLock};

use icu_collator::options::{CollatorOptions, Strength};
use icu_collator::{Collator, CollatorBorrowed, CollatorPreferences};
use icu_properties::CodePointMapData;
use icu_properties::props::{GeneralCategory, GeneralCategoryGroup, Script};

use crate::util::{
    is_blank, is_unicode_digit, kotlin_trim, starts_with_ignore_case, unicode_digit_value,
};

/// What kind of item an unknown name stands in for (so the UI can show "Unknown Artist", …).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Placeholder {
    /// An album with no name.
    Album,
    /// An artist with no name.
    Artist,
    /// A genre with no name.
    Genre,
}

/// How a token is compared.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum TokenType {
    /// A digit string, compared by magnitude ("65").
    Numeric,
    /// A plain string compared with the collator ("65daysofstatic").
    Lexicographic,
}

/// One comparable part of a name: its source text and primary-strength collation key.
#[derive(Clone)]
pub struct Token {
    source: Box<str>,
    key: Box<[u8]>,
    kind: TokenType,
}

impl Token {
    fn new(source: &str, kind: TokenType) -> Token {
        Token { key: collation_key(source), source: source.into(), kind }
    }

    /// The source text the collation key was built from (`collationKey.sourceString`).
    pub fn value(&self) -> &str {
        &self.source
    }

    /// The token type.
    pub fn kind(&self) -> TokenType {
        self.kind
    }

    /// `Token.compareTo`: numeric tokens first; numeric tokens of different (UTF-16) length
    /// compare by length; otherwise by collation key.
    pub fn compare(&self, other: &Token) -> Ordering {
        let mode = self.kind.cmp(&other.kind);
        if mode != Ordering::Equal {
            return mode;
        }
        if self.kind == TokenType::Numeric {
            let a = self.source.encode_utf16().count();
            let b = other.source.encode_utf16().count();
            if a != b {
                return a.cmp(&b);
            }
        }
        self.key.cmp(&other.key)
    }
}

impl PartialEq for Token {
    /// Tokens are equal if their collation keys and types are (`Token.equals`).
    fn eq(&self, other: &Self) -> bool {
        self.key == other.key && self.kind == other.kind
    }
}
impl Eq for Token {}

impl fmt::Debug for Token {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}({:?})", self.kind, self.source)
    }
}

/// The name of a music item.
///
/// A [`Name::Known`] carries the raw tag value, the optional sort tag and the tokens used for
/// sorting. Equality and hashing are over (naming mode, raw, sort), like the original Kotlin data
/// classes; ordering is the separate [`Name::compare`] (it can report two different names as
/// equal, e.g. differing only in case, so it is deliberately not an `Ord` impl).
#[derive(Clone)]
pub enum Name {
    /// A name obtained from tags (or file/folder names).
    Known(Arc<KnownName>),
    /// A placeholder for a missing name.
    Unknown(Placeholder),
}

/// The data of a [`Name::Known`].
pub struct KnownName {
    raw: String,
    sort: Option<String>,
    intelligent: bool,
    tokens: Vec<Token>,
}

impl Name {
    /// The raw name, if known.
    pub fn raw(&self) -> Option<&str> {
        match self {
            Name::Known(k) => Some(&k.raw),
            Name::Unknown(_) => None,
        }
    }

    /// The sort name tag, if any.
    pub fn sort(&self) -> Option<&str> {
        match self {
            Name::Known(k) => k.sort.as_deref(),
            Name::Unknown(_) => None,
        }
    }

    /// The comparison tokens (empty for unknown names).
    pub fn tokens(&self) -> &[Token] {
        match self {
            Name::Known(k) => &k.tokens,
            Name::Unknown(_) => &[],
        }
    }

    /// The placeholder, if this name is unknown.
    pub fn placeholder(&self) -> Option<Placeholder> {
        match self {
            Name::Known(_) => None,
            Name::Unknown(p) => Some(*p),
        }
    }

    /// Whether this is a known name.
    pub fn is_known(&self) -> bool {
        matches!(self, Name::Known(_))
    }

    /// Sort comparison (`Name.compareTo`): unknown names first; known names token by token, then
    /// by token count.
    pub fn compare(&self, other: &Name) -> Ordering {
        match (self, other) {
            (Name::Unknown(_), Name::Unknown(_)) => Ordering::Equal,
            (Name::Unknown(_), Name::Known(_)) => Ordering::Less,
            (Name::Known(_), Name::Unknown(_)) => Ordering::Greater,
            (Name::Known(a), Name::Known(b)) => {
                for (x, y) in a.tokens.iter().zip(b.tokens.iter()) {
                    let c = x.compare(y);
                    if c != Ordering::Equal {
                        return c;
                    }
                }
                a.tokens.len().cmp(&b.tokens.len())
            }
        }
    }
}

impl PartialEq for Name {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Name::Known(a), Name::Known(b)) => {
                Arc::ptr_eq(a, b)
                    || (a.intelligent == b.intelligent && a.raw == b.raw && a.sort == b.sort)
            }
            (Name::Unknown(a), Name::Unknown(b)) => a == b,
            _ => false,
        }
    }
}
impl Eq for Name {}

impl Hash for Name {
    fn hash<H: Hasher>(&self, state: &mut H) {
        match self {
            Name::Known(k) => {
                0u8.hash(state);
                k.intelligent.hash(state);
                k.raw.hash(state);
                k.sort.hash(state);
            }
            Name::Unknown(p) => {
                1u8.hash(state);
                p.hash(state);
            }
        }
    }
}

impl fmt::Debug for Name {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Name::Known(k) => write!(f, "Name({:?}, sort={:?})", k.raw, k.sort),
            Name::Unknown(p) => write!(f, "Name::Unknown({p:?})"),
        }
    }
}

/// How names are tokenized for sorting: the "intelligent sorting" setting.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Naming {
    /// Strip English articles, split numeric runs and compare them by magnitude, transliterate
    /// non-Latin scripts (`IntelligentNaming`).
    Intelligent,
    /// A single punctuation-stripped token (`SimpleNaming`).
    Simple,
}

impl Naming {
    /// `Naming.name(raw, sort, placeholder)`.
    pub fn name(&self, raw: Option<&str>, sort: Option<&str>, placeholder: Placeholder) -> Name {
        match raw {
            Some(raw) => self.known(raw, sort),
            None => Name::Unknown(placeholder),
        }
    }

    /// `Naming.name(raw, sort)`: always a known name.
    pub fn known(&self, raw: &str, sort: Option<&str>) -> Name {
        let basis = sort.unwrap_or(raw);
        let tokens = match self {
            Naming::Simple => simple_tokens(basis),
            Naming::Intelligent => intelligent_tokens(basis),
        };
        Name::Known(Arc::new(KnownName {
            raw: raw.to_owned(),
            sort: sort.map(str::to_owned),
            intelligent: *self == Naming::Intelligent,
            tokens,
        }))
    }
}

/// `\p{Punct}` as evaluated by Android's ICU-backed regex engine: Unicode punctuation, i.e.
/// general category P* (Pc, Pd, Ps, Pe, Pi, Pf, Po). Unlike POSIX/Java SE `\p{Punct}`, this
/// excludes the ASCII symbols `$+<=>^|~` and the backtick (categories Sc/Sm/Sk) and includes
/// non-ASCII punctuation such as `\u{2019}` or `\u{3002}`.
pub fn is_unicode_punctuation(c: char) -> bool {
    if c.is_ascii() {
        c.is_ascii_punctuation() && !matches!(c, '$' | '+' | '<' | '=' | '>' | '^' | '`' | '|' | '~')
    } else {
        GeneralCategoryGroup::Punctuation.contains(CodePointMapData::<GeneralCategory>::new().get(c))
    }
}

/// `[\p{Punct}+]` as evaluated by Android's ICU-backed regex engine: Unicode punctuation
/// (general category P*) plus `+`.
fn is_punct(c: char) -> bool {
    c == '+' || is_unicode_punctuation(c)
}

fn simple_tokens(name: &str) -> Vec<Token> {
    let removed: String = name.chars().filter(|c| !is_punct(*c)).collect();
    let trimmed = kotlin_trim(&removed);
    let stripped = if trimmed.is_empty() { name } else { trimmed };
    vec![Token::new(stripped, TokenType::Lexicographic)]
}

fn intelligent_tokens(name: &str) -> Vec<Token> {
    let replaced: String = name.chars().map(|c| if is_punct(c) { ' ' } else { c }).collect();
    let base: &str = if is_blank(&replaced) { name } else { &replaced };
    let len16 = base.encode_utf16().count();
    let articled = if len16 > 4 && starts_with_ignore_case(base, "the ") {
        &base[4..]
    } else if len16 > 3 && starts_with_ignore_case(base, "an ") {
        &base[3..]
    } else if len16 > 2 && starts_with_ignore_case(base, "a ") {
        &base[2..]
    } else {
        base
    };
    let stripped = transliterate_to_latin(articled);

    // TOKEN_REGEX = (\d+)|(\D+): maximal runs of digits and non-digits.
    let mut tokens = Vec::new();
    let mut run = String::new();
    let mut run_is_digit = false;
    let flush = |run: &mut String, is_digit: bool, tokens: &mut Vec<Token>| {
        if run.is_empty() {
            return;
        }
        let trimmed = kotlin_trim(run);
        let token = if trimmed.is_empty() { run.as_str() } else { trimmed };
        if is_digit {
            let digits = token.trim_start_matches(|c| unicode_digit_value(c) == Some(0));
            let digits = if digits.is_empty() { token } else { digits };
            tokens.push(Token::new(digits, TokenType::Numeric));
        } else {
            tokens.push(Token::new(token, TokenType::Lexicographic));
        }
        run.clear();
    };
    for c in stripped.chars() {
        let d = is_unicode_digit(c);
        if !run.is_empty() && d != run_is_digit {
            flush(&mut run, run_is_digit, &mut tokens);
        }
        run_is_digit = d;
        run.push(c);
    }
    flush(&mut run, run_is_digit, &mut tokens);
    tokens
}

/// Approximates ICU's `Any-Latin` transliterator (applied by the original on Android 10+):
/// characters of non-Latin scripts are romanized with `deunicode`; Latin, Common and Inherited
/// script characters (and anything without a romanization) are kept as-is.
fn transliterate_to_latin(s: &str) -> String {
    if s.is_ascii() {
        return s.to_owned();
    }
    let scripts = CodePointMapData::<Script>::new();
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        let script = scripts.get(c);
        if c.is_ascii()
            || script == Script::Latin
            || script == Script::Common
            || script == Script::Inherited
            || script == Script::Unknown
        {
            out.push(c);
        } else {
            match deunicode::deunicode_char(c) {
                Some(r) if !r.is_empty() && r != "[?]" => out.push_str(r),
                _ => out.push(c),
            }
        }
    }
    out
}

fn new_collator(prefs: CollatorPreferences) -> CollatorBorrowed<'static> {
    let mut options = CollatorOptions::default();
    options.strength = Some(Strength::Primary);
    Collator::try_new(prefs, options)
        .or_else(|_| Collator::try_new(CollatorPreferences::default(), options))
        .expect("root collation data is compiled in")
}

static COLLATOR: LazyLock<RwLock<CollatorBorrowed<'static>>> =
    LazyLock::new(|| RwLock::new(new_collator(CollatorPreferences::default())));

/// Set the locale used for name collation (Java's `Collator.getInstance()` uses the device
/// locale). Call once at startup, before loading music; names created earlier keep their keys.
/// Unknown or malformed tags fall back to the root collation.
pub fn set_collation_locale(bcp47: &str) {
    let prefs = icu_locale_core::Locale::try_from_str(bcp47)
        .map(|l| CollatorPreferences::from(&l))
        .unwrap_or_default();
    let collator = new_collator(prefs);
    *COLLATOR.write().unwrap_or_else(|e| e.into_inner()) = collator;
}

fn collation_key(s: &str) -> Box<[u8]> {
    let collator = COLLATOR.read().unwrap_or_else(|e| e.into_inner());
    let mut key = Vec::with_capacity(s.len() + 2);
    let _ = collator.write_sort_key_to(s, &mut key);
    key.into_boxed_slice()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn simple(raw: &str, sort: Option<&str>) -> Name {
        Naming::Simple.known(raw, sort)
    }
    fn intel(raw: &str, sort: Option<&str>) -> Name {
        Naming::Intelligent.known(raw, sort)
    }
    fn toks(n: &Name) -> Vec<(&str, TokenType)> {
        n.tokens().iter().map(|t| (t.value(), t.kind())).collect()
    }
    use TokenType::*;

    // Ported from NamingTest.kt. Where the JVM (Robolectric) and Android regex engines disagree
    // on `\p{Punct}` (ASCII symbols like `=` are punctuation on the JVM but not in ICU), these
    // tests follow Android, which is what the shipped app did.
    #[test]
    fn simple_naming() {
        let n = simple("Loveless", None);
        assert_eq!(n.raw(), Some("Loveless"));
        assert_eq!(n.sort(), None);
        assert_eq!(toks(&n), [("Loveless", Lexicographic)]);
        assert_eq!(toks(&simple("alt-J", None)), [("altJ", Lexicographic)]);
        assert_eq!(toks(&simple("!!!", None)), [("!!!", Lexicographic)]);
        assert_eq!(toks(&simple("& Yet & Yet", None)), [("Yet  Yet", Lexicographic)]);
        assert_eq!(toks(&simple("The Smile", Some("Smile"))), [("Smile", Lexicographic)]);
    }

    #[test]
    fn intelligent_naming() {
        assert_eq!(toks(&intel("Loveless", None)), [("Loveless", Lexicographic)]);
        assert_eq!(toks(&intel("15 Step", None)), [("15", Numeric), ("Step", Lexicographic)]);
        assert_eq!(toks(&intel("23Kid", None)), [("23", Numeric), ("Kid", Lexicographic)]);
        assert_eq!(
            toks(&intel("Foo 1 2 Bar", None)),
            [("Foo", Lexicographic), ("1", Numeric), (" ", Lexicographic), ("2", Numeric), ("Bar", Lexicographic)]
        );
        assert_eq!(toks(&intel("Foo12Bar", None)), [("Foo", Lexicographic), ("12", Numeric), ("Bar", Lexicographic)]);
        assert_eq!(toks(&intel("Foo 1", None)), [("Foo", Lexicographic), ("1", Numeric)]);
        assert_eq!(toks(&intel("Error404", None)), [("Error", Lexicographic), ("404", Numeric)]);
        assert_eq!(toks(&intel("The National Anthem", None)), [("National Anthem", Lexicographic)]);
        assert_eq!(toks(&intel("An Eagle in Your Mind", None)), [("Eagle in Your Mind", Lexicographic)]);
        assert_eq!(toks(&intel("A Song For Our Fathers", None)), [("Song For Our Fathers", Lexicographic)]);
        assert_eq!(toks(&intel("alt-J", None)), [("alt J", Lexicographic)]);
        assert_eq!(toks(&intel("!!!", None)), [("!!!", Lexicographic)]);
        assert_eq!(toks(&intel("the 1", None)), [("1", Numeric)]);
        assert_eq!(toks(&intel("& Yet & Yet", None)), [("Yet   Yet", Lexicographic)]);
        assert_eq!(
            toks(&intel("Design : 2 : 3", None)),
            [("Design", Lexicographic), ("2", Numeric), ("   ", Lexicographic), ("3", Numeric)]
        );
        // '+' is in the class explicitly; '=' is a math symbol, not punctuation, on Android.
        assert_eq!(
            toks(&intel("2 + 2 = 5", None)),
            [("2", Numeric), ("   ", Lexicographic), ("2", Numeric), ("=", Lexicographic), ("5", Numeric)]
        );
        assert_eq!(toks(&intel("The Smile", Some("Smile"))), [("Smile", Lexicographic)]);
        assert_eq!(toks(&intel("007", None)), [("7", Numeric)]);
        assert_eq!(toks(&intel("000", None)), [("000", Numeric)]);
    }

    #[test]
    fn equality() {
        assert_eq!(simple("The Same", Some("Same")), simple("The Same", Some("Same")));
        assert_ne!(simple("The Same", Some("Same")), simple("The Same", None));
        assert_ne!(intel("The Same", Some("Same")), intel("Same", Some("Same")));
        assert_ne!(simple("X", None), intel("X", None));
    }

    #[test]
    fn comparison() {
        let lt = |a: &Name, b: &Name| assert_eq!(a.compare(b), Ordering::Less, "{a:?} < {b:?}");
        let gt = |a: &Name, b: &Name| assert_eq!(a.compare(b), Ordering::Greater, "{a:?} > {b:?}");
        lt(&simple("A", None), &simple("B", None));
        lt(&simple("A Brain in a Bottle", None), &simple("Acid Rain", None));
        lt(&simple("A Brain in a Bottle", None), &simple("Boralis / Contrastellar", None));
        lt(&simple("A Brain in a Bottle", None), &simple("Breathe In", None));
        gt(&simple("15 Step", None), &simple("128 Harps", None));
        lt(&simple("15 Step", None), &simple("1969", None));
        gt(&simple("A", Some("C")), &simple("B", None));
        lt(&simple("D", Some("A")), &simple("C", Some("B")));
        lt(&intel("A", None), &intel("B", None));
        gt(&intel("A Brain in a Bottle", None), &intel("Acid Rain", None));
        gt(&intel("A Brain in a Bottle", None), &intel("Boralis / Contrastellar", None));
        lt(&intel("A Brain in a Bottle", None), &intel("Breathe In", None));
        lt(&intel("15 Step", None), &intel("128 Harps", None));
        lt(&intel("128 Harps", None), &intel("1969", None));
        lt(&intel("15 Step", None), &intel("1969", None));
        lt(&intel("15-9", None), &intel("15-10", None));
        lt(&intel("15-10", None), &intel("16-1", None));
        lt(&intel("15-9", None), &intel("16-1", None));
        lt(&intel("D", Some("A")), &intel("C", Some("B")));
        lt(&Name::Unknown(Placeholder::Album), &intel("A", None));
        assert_eq!(Name::Unknown(Placeholder::Album).compare(&Name::Unknown(Placeholder::Artist)), Ordering::Equal);
        // Primary strength: case and accents are ignored
        assert_eq!(intel("Émile", None).compare(&intel("emile", None)), Ordering::Equal);
    }

    #[test]
    fn transliteration() {
        let n = intel("Москва", None);
        assert_eq!(toks(&n), [("Moskva", Lexicographic)]);
        // Latin with diacritics is left to the collator
        assert_eq!(toks(&intel("Café", None)), [("Café", Lexicographic)]);
    }
}
