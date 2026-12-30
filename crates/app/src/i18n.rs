//! Translations: the gettext catalogs (`translations/<lang>/LC_MESSAGES/coverture.po`) for the
//! views ([`tr`], [`tr_fmt`], [`plural`]) and, as a core [`Localizer`], for view-model texts,
//! toasts and notifications built by the core.
//!
//! The catalogs use brace placeholders (`{0}`, `{n}`); the core formats Java templates
//! (`%1$s`, `%.1f`, `%d`). Each translated template is converted back, taking every argument's
//! conversion (e.g. the `.1f` precision of `fmt_db_pos`) from the original English template.
//! Plural forms are chosen by evaluating the catalog's `Plural-Forms` expression.
//!
//! [`localizer()`] is the process-wide instance; [`set_language`] switches it at runtime.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock, RwLock};

use coverture_core::text::{EnglishLocalizer, Localizer, english_string, PLURALS};
use coverture_ui::SharedString;

use crate::generated::string_keys::{PLURALS as UI_PLURALS, STRINGS};

mod catalogs {
    include!(concat!(env!("OUT_DIR"), "/catalogs.rs"));
}

// ---------------------------------------------------------------------------------------------
// Plural-Forms expressions (C subset)

#[derive(Debug, Clone)]
enum Expr {
    N,
    Num(i64),
    Not(Box<Expr>),
    Bin(Op, Box<Expr>, Box<Expr>),
    Cond(Box<Expr>, Box<Expr>, Box<Expr>),
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Op {
    Or,
    And,
    Eq,
    Ne,
    Lt,
    Gt,
    Le,
    Ge,
    Add,
    Sub,
    Mul,
    Div,
    Mod,
}

impl Op {
    fn prec(self) -> u8 {
        match self {
            Op::Or => 1,
            Op::And => 2,
            Op::Eq | Op::Ne => 3,
            Op::Lt | Op::Gt | Op::Le | Op::Ge => 4,
            Op::Add | Op::Sub => 5,
            Op::Mul | Op::Div | Op::Mod => 6,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    N,
    Num(i64),
    Op(Op),
    Not,
    Q,
    Colon,
    LParen,
    RParen,
}

fn tokenize(s: &str) -> Option<Vec<Tok>> {
    let b = s.as_bytes();
    let mut i = 0;
    let mut out = Vec::new();
    while i < b.len() {
        let c = b[i];
        let two = if i + 1 < b.len() { &s[i..i + 2] } else { "" };
        let op2 = match two {
            "||" => Some(Op::Or),
            "&&" => Some(Op::And),
            "==" => Some(Op::Eq),
            "!=" => Some(Op::Ne),
            "<=" => Some(Op::Le),
            ">=" => Some(Op::Ge),
            _ => None,
        };
        if let Some(op) = op2 {
            out.push(Tok::Op(op));
            i += 2;
            continue;
        }
        match c {
            b' ' | b'\t' | b'\n' | b';' => {}
            b'n' => out.push(Tok::N),
            b'0'..=b'9' => {
                let start = i;
                while i + 1 < b.len() && b[i + 1].is_ascii_digit() {
                    i += 1;
                }
                out.push(Tok::Num(s[start..=i].parse().ok()?));
            }
            b'<' => out.push(Tok::Op(Op::Lt)),
            b'>' => out.push(Tok::Op(Op::Gt)),
            b'+' => out.push(Tok::Op(Op::Add)),
            b'-' => out.push(Tok::Op(Op::Sub)),
            b'*' => out.push(Tok::Op(Op::Mul)),
            b'/' => out.push(Tok::Op(Op::Div)),
            b'%' => out.push(Tok::Op(Op::Mod)),
            b'!' => out.push(Tok::Not),
            b'?' => out.push(Tok::Q),
            b':' => out.push(Tok::Colon),
            b'(' => out.push(Tok::LParen),
            b')' => out.push(Tok::RParen),
            _ => return None,
        }
        i += 1;
    }
    Some(out)
}

struct Parser {
    toks: Vec<Tok>,
    pos: usize,
}

impl Parser {
    fn peek(&self) -> Option<&Tok> {
        self.toks.get(self.pos)
    }
    fn next(&mut self) -> Option<Tok> {
        let t = self.toks.get(self.pos).cloned();
        self.pos += 1;
        t
    }
    fn ternary(&mut self) -> Option<Expr> {
        let cond = self.binary(1)?;
        if self.peek() == Some(&Tok::Q) {
            self.next();
            let a = self.ternary()?;
            if self.next()? != Tok::Colon {
                return None;
            }
            let b = self.ternary()?;
            return Some(Expr::Cond(Box::new(cond), Box::new(a), Box::new(b)));
        }
        Some(cond)
    }
    fn binary(&mut self, min: u8) -> Option<Expr> {
        // Precedence climbing, left associative: operands bind tighter than `min`.
        let mut lhs = self.unary()?;
        while let Some(Tok::Op(op)) = self.peek().cloned() {
            if op.prec() < min {
                break;
            }
            self.next();
            let rhs = self.binary(op.prec() + 1)?;
            lhs = Expr::Bin(op, Box::new(lhs), Box::new(rhs));
        }
        Some(lhs)
    }
    fn unary(&mut self) -> Option<Expr> {
        match self.next()? {
            Tok::N => Some(Expr::N),
            Tok::Num(v) => Some(Expr::Num(v)),
            Tok::Not => Some(Expr::Not(Box::new(self.unary()?))),
            Tok::LParen => {
                let e = self.ternary()?;
                (self.next()? == Tok::RParen).then_some(e)
            }
            _ => None,
        }
    }
}

fn parse_expr(s: &str) -> Option<Expr> {
    let mut p = Parser { toks: tokenize(s)?, pos: 0 };
    let e = p.ternary()?;
    (p.pos == p.toks.len()).then_some(e)
}

fn eval(e: &Expr, n: i64) -> i64 {
    match e {
        Expr::N => n,
        Expr::Num(v) => *v,
        Expr::Not(a) => (eval(a, n) == 0) as i64,
        Expr::Cond(c, a, b) => {
            if eval(c, n) != 0 {
                eval(a, n)
            } else {
                eval(b, n)
            }
        }
        Expr::Bin(op, a, b) => {
            let (x, y) = (eval(a, n), eval(b, n));
            match op {
                Op::Or => (x != 0 || y != 0) as i64,
                Op::And => (x != 0 && y != 0) as i64,
                Op::Eq => (x == y) as i64,
                Op::Ne => (x != y) as i64,
                Op::Lt => (x < y) as i64,
                Op::Gt => (x > y) as i64,
                Op::Le => (x <= y) as i64,
                Op::Ge => (x >= y) as i64,
                Op::Add => x.wrapping_add(y),
                Op::Sub => x.wrapping_sub(y),
                Op::Mul => x.wrapping_mul(y),
                Op::Div => x.checked_div(y).unwrap_or(0),
                Op::Mod => x.checked_rem(y).unwrap_or(0),
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// .po parsing

/// One language's translations (templates with brace placeholders).
pub struct Catalog {
    /// Bundled language name (`de`, `pt_BR`).
    pub language: &'static str,
    strings: HashMap<String, String>,
    plurals: HashMap<String, Vec<String>>,
    plural_expr: Option<Expr>,
}

fn unquote(line: &str) -> Option<String> {
    let s = line.trim();
    let s = s.strip_prefix('"')?.strip_suffix('"')?;
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some(o) => out.push(o),
            None => {}
        }
    }
    Some(out)
}

impl Catalog {
    /// Parse a gettext catalog.
    pub fn parse(language: &'static str, po: &str) -> Catalog {
        #[derive(Default)]
        struct Entry {
            ctx: Option<String>,
            id: String,
            plural: bool,
            strs: Vec<String>,
        }
        let mut entries: Vec<Entry> = Vec::new();
        let mut cur = Entry::default();
        // Which field continuation lines append to: 0 ctx, 1 id, 2 id_plural, 3+k msgstr[k].
        let mut field = usize::MAX;
        let flush = |cur: &mut Entry, entries: &mut Vec<Entry>| {
            if !cur.id.is_empty() || !cur.strs.is_empty() || cur.ctx.is_some() {
                entries.push(std::mem::take(cur));
            }
        };
        for line in po.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let append = |cur: &mut Entry, field: usize, s: String| match field {
                0 => cur.ctx.get_or_insert_with(String::new).push_str(&s),
                1 => cur.id.push_str(&s),
                2 => {}
                k if k >= 3 => {
                    if let Some(v) = cur.strs.get_mut(k - 3) {
                        v.push_str(&s)
                    }
                }
                _ => {}
            };
            if let Some(rest) = line.strip_prefix("msgctxt ") {
                flush(&mut cur, &mut entries);
                field = 0;
                cur.ctx = Some(String::new());
                append(&mut cur, 0, unquote(rest).unwrap_or_default());
            } else if let Some(rest) = line.strip_prefix("msgid_plural ") {
                cur.plural = true;
                field = 2;
                let _ = rest;
            } else if let Some(rest) = line.strip_prefix("msgid ") {
                if !cur.strs.is_empty() {
                    flush(&mut cur, &mut entries);
                }
                field = 1;
                append(&mut cur, 1, unquote(rest).unwrap_or_default());
            } else if let Some(rest) = line.strip_prefix("msgstr[") {
                let (idx, rest) = rest.split_once(']').unwrap_or(("0", ""));
                let k: usize = idx.parse().unwrap_or(0);
                while cur.strs.len() <= k {
                    cur.strs.push(String::new());
                }
                field = 3 + k;
                cur.strs[k] = unquote(rest.trim()).unwrap_or_default();
            } else if let Some(rest) = line.strip_prefix("msgstr ") {
                cur.strs = vec![unquote(rest).unwrap_or_default()];
                field = 3;
            } else if line.starts_with('"') {
                append(&mut cur, field, unquote(line).unwrap_or_default());
            }
        }
        flush(&mut cur, &mut entries);

        let mut strings = HashMap::new();
        let mut plurals = HashMap::new();
        let mut plural_expr = None;
        for e in entries {
            match e.ctx {
                None if e.id.is_empty() => {
                    // Header.
                    let header = e.strs.first().cloned().unwrap_or_default();
                    for l in header.lines() {
                        if let Some(rest) = l.strip_prefix("Plural-Forms:")
                            && let Some((_, expr)) = rest.split_once("plural=")
                        {
                            plural_expr = parse_expr(expr.trim().trim_end_matches(';'));
                        }
                    }
                }
                Some(key) if e.plural => {
                    plurals.insert(key, e.strs);
                }
                Some(key) => {
                    if let Some(s) = e.strs.into_iter().next()
                        && !s.is_empty()
                    {
                        strings.insert(key, s);
                    }
                }
                None => {}
            }
        }
        Catalog { language, strings, plurals, plural_expr }
    }

    /// The translated template (brace placeholders) of a string resource.
    pub fn raw(&self, key: &str) -> Option<&str> {
        self.strings.get(key).map(String::as_str)
    }

    /// The gettext plural form index for `n`.
    pub fn plural_index(&self, n: i64) -> usize {
        match &self.plural_expr {
            Some(e) => eval(e, n).max(0) as usize,
            None => usize::from(n != 1),
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Template conversion

/// Java conversions per argument index of an English template (`"%1$s • %2$.1f"`).
fn java_specs(template: &str) -> Vec<String> {
    let mut specs: Vec<String> = Vec::new();
    let mut chars = template.chars().peekable();
    let mut implicit = 0usize;
    while let Some(c) = chars.next() {
        if c != '%' {
            continue;
        }
        let mut spec = String::new();
        let conv = loop {
            match chars.next() {
                Some(ch) if ch.is_ascii_alphabetic() || ch == '%' => break Some(ch),
                Some(ch) => spec.push(ch),
                None => break None,
            }
        };
        let Some(conv) = conv else { break };
        if conv == '%' || conv == 'n' {
            continue;
        }
        let (index, rest) = match spec.split_once('$') {
            Some((i, r)) => (i.parse::<usize>().ok().map(|i| i.saturating_sub(1)), r.to_owned()),
            None => (None, spec.clone()),
        };
        let index = index.unwrap_or_else(|| {
            implicit += 1;
            implicit - 1
        });
        if specs.len() <= index {
            specs.resize(index + 1, "s".to_owned());
        }
        specs[index] = format!("{rest}{conv}");
    }
    specs
}

/// Convert a brace template (`{0}`, `{n}`, `{{`) to a Java one, with each argument's
/// conversion taken from `specs`.
fn braces_to_java(template: &str, specs: &[String]) -> String {
    let mut out = String::with_capacity(template.len() + 8);
    let mut chars = template.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '%' => out.push_str("%%"),
            '{' if chars.peek() == Some(&'{') => {
                chars.next();
                out.push('{');
            }
            '}' if chars.peek() == Some(&'}') => {
                chars.next();
                out.push('}');
            }
            '{' => {
                let mut inner = String::new();
                for ch in chars.by_ref() {
                    if ch == '}' {
                        break;
                    }
                    inner.push(ch);
                }
                if inner == "n" {
                    out.push_str("%1$d");
                } else if let Ok(i) = inner.parse::<usize>() {
                    let spec = specs.get(i).map(String::as_str).unwrap_or("s");
                    out.push_str(&format!("%{}${spec}", i + 1));
                } else {
                    out.push('{');
                    out.push_str(&inner);
                    out.push('}');
                }
            }
            c => out.push(c),
        }
    }
    out
}

// ---------------------------------------------------------------------------------------------
// The localizer

fn catalog_cache() -> &'static Mutex<HashMap<&'static str, Arc<Catalog>>> {
    static CACHE: OnceLock<Mutex<HashMap<&'static str, Arc<Catalog>>>> = OnceLock::new();
    CACHE.get_or_init(Default::default)
}

/// The parsed catalog of a bundled language (`""` = English: none).
pub fn catalog(language: &str) -> Option<Arc<Catalog>> {
    let (name, packed) = catalogs::CATALOGS.iter().find(|(n, _)| *n == language)?;
    let mut cache = catalog_cache().lock().unwrap();
    if let Some(c) = cache.get(name) {
        return Some(c.clone());
    }
    // The .po text only lives for the parse: the catalog owns copies of what it keeps.
    let po = match miniz_oxide::inflate::decompress_to_vec(packed) {
        Ok(bytes) => String::from_utf8(bytes).ok()?,
        Err(e) => {
            log::error!("translation catalog {name} is corrupt: {e:?}");
            return None;
        }
    };
    Some(cache.entry(name).or_insert_with(|| Arc::new(Catalog::parse(name, &po))).clone())
}

/// Names of the bundled languages.
pub fn languages() -> impl Iterator<Item = &'static str> {
    catalogs::CATALOGS.iter().map(|(n, _)| *n)
}

/// A [`Localizer`] over the bundled catalogs, switchable at runtime. English strings are the
/// fallback for missing keys and untranslated entries.
pub struct CatalogLocalizer {
    current: RwLock<Option<Arc<Catalog>>>,
    tag: RwLock<String>,
}

impl CatalogLocalizer {
    /// A localizer for a BCP-47 / Android locale tag.
    pub fn new(tag: &str) -> Self {
        let l = CatalogLocalizer { current: RwLock::new(None), tag: RwLock::new(String::new()) };
        l.set_locale(tag);
        l
    }

    /// Switch the language (`"de-DE"`, `"pt-BR"`, `"zh-Hant"`, ...).
    pub fn set_locale(&self, tag: &str) {
        let lang = crate::support::bundled_language_for(tag);
        *self.current.write().unwrap() = if lang.is_empty() { None } else { catalog(lang) };
        *self.tag.write().unwrap() = tag.to_owned();
    }

    /// The current locale tag.
    pub fn locale(&self) -> String {
        self.tag.read().unwrap().clone()
    }

    /// The selected bundled language (`""` for English).
    pub fn language(&self) -> &'static str {
        self.current.read().unwrap().as_ref().map(|c| c.language).unwrap_or("")
    }
}

impl Localizer for CatalogLocalizer {
    fn string(&self, key: &str) -> Option<String> {
        let english = english_string(key);
        if let Some(cat) = self.current.read().unwrap().as_ref()
            && let Some(t) = cat.raw(key)
        {
            let specs = english.map(java_specs).unwrap_or_default();
            return Some(braces_to_java(t, &specs));
        }
        english.map(str::to_owned)
    }

    fn plural(&self, key: &str, count: i64) -> Option<String> {
        if let Some(cat) = self.current.read().unwrap().as_ref()
            && let Some(forms) = cat.plurals.get(key)
        {
            let i = cat.plural_index(count);
            if let Some(t) = forms.get(i).or(forms.last()).filter(|t| !t.is_empty()) {
                let english = PLURALS.iter().find(|(k, _, _)| *k == key).map(|(_, _, other)| *other).unwrap_or("%d");
                return Some(braces_to_java(t, &java_specs(english)));
            }
        }
        EnglishLocalizer.plural(key, count)
    }
}

/// The process-wide localizer (English until [`set_language`] is called). Pass it to the
/// platform (`SystemConfig::localizer` on Android) so the core resolves with it too.
pub fn localizer() -> Arc<CatalogLocalizer> {
    static L: OnceLock<Arc<CatalogLocalizer>> = OnceLock::new();
    L.get_or_init(|| Arc::new(CatalogLocalizer::new(""))).clone()
}

/// Switch the process-wide localizer.
pub fn set_language(tag: &str) {
    localizer().set_locale(tag);
}

// ---------------------------------------------------------------------------------------------
// Texts of the views

/// The views' language. Kept apart from the process-wide localizer: a window can preview another.
#[derive(Default)]
struct UiLanguage {
    catalog: Option<Arc<Catalog>>,
    /// Finished texts by key: a view asks for the same ones in every frame.
    cache: HashMap<String, SharedString>,
}

thread_local! {
    static UI: RefCell<UiLanguage> = RefCell::default();
}

/// Switches the language of the views (a bundled name such as `de`, `""` for English).
pub fn set_ui_language(language: &str) {
    UI.with(|u| {
        let mut u = u.borrow_mut();
        if u.catalog.as_ref().map_or("", |c| c.language) != language {
            *u = UiLanguage { catalog: catalog(language), cache: HashMap::new() };
        }
    });
    coverture_ui::mark_dirty();
}

/// Fills `{0}`, `{1}`, … and `{n}` (the first one) of a template.
fn fill(template: &str, args: &[&str]) -> String {
    let mut out = String::with_capacity(template.len() + 16);
    let mut rest = template;
    while let Some(i) = rest.find(['{', '}']) {
        out.push_str(&rest[..i]);
        let brace = &rest[i..i + 1];
        rest = &rest[i + 1..];
        if let Some(r) = rest.strip_prefix(brace) {
            out.push_str(brace);
            rest = r;
        } else if brace == "{"
            && let Some((name, r)) = rest.split_once('}')
        {
            let index = if name == "n" { Some(0) } else { name.parse().ok() };
            out.push_str(index.and_then(|i: usize| args.get(i)).copied().unwrap_or(""));
            rest = r;
        }
    }
    out.push_str(rest);
    out
}

/// The text of the string resource `key` in the views' language (the key itself if unknown).
pub fn tr(key: &str) -> SharedString {
    UI.with(|u| {
        let mut u = u.borrow_mut();
        if let Some(t) = u.cache.get(key) {
            return t.clone();
        }
        let t: SharedString = fill(raw(&u, key).unwrap_or(key), &[]).into();
        u.cache.insert(key.to_owned(), t.clone());
        t
    })
}

fn raw<'a>(u: &'a UiLanguage, key: &str) -> Option<&'a str> {
    let english = || STRINGS.binary_search_by(|(k, _)| (*k).cmp(key)).ok().map(|i| STRINGS[i].1);
    u.catalog.as_ref().and_then(|c| c.raw(key)).or_else(english)
}

/// Like [`tr`], with arguments.
pub fn tr_fmt(key: &str, args: &[&str]) -> SharedString {
    UI.with(|u| fill(raw(&u.borrow(), key).unwrap_or(key), args).into())
}

/// The form of the plural resource `key` for `n`, with the number filled in.
pub fn plural(key: &str, n: i32) -> SharedString {
    UI.with(|u| {
        let u = u.borrow();
        let translated = u.catalog.as_ref().and_then(|c| {
            let forms = c.plurals.get(key)?;
            forms.get(c.plural_index(n as i64)).or(forms.last()).filter(|t| !t.is_empty())
        });
        let english = || {
            let (_, one, other) = UI_PLURALS.iter().find(|(k, ..)| *k == key)?;
            Some(if n == 1 { *one } else { *other })
        };
        let n = n.to_string();
        translated.map(String::as_str).or_else(english).map_or_else(|| n.clone(), |t| fill(t, &[&n])).into()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use coverture_core::text::Text;

    #[test]
    fn plural_expressions() {
        let e = parse_expr("(n % 10 == 1 && n % 100 != 11 ? 0 : n % 10 >= 2 && n % 10 <= 4 && (n % 100 < 10 || n % 100 >= 20) ? 1 : 2)").unwrap();
        assert_eq!([1, 2, 5, 11, 21, 22, 25].map(|n| eval(&e, n)), [0, 1, 2, 2, 0, 1, 2]);
        let e = parse_expr("(n != 1)").unwrap();
        assert_eq!([0, 1, 2].map(|n| eval(&e, n)), [1, 0, 1]);
        let e = parse_expr("0").unwrap();
        assert_eq!(eval(&e, 7), 0);
        let e = parse_expr("(n == 0 ? 0 : n == 1 ? 1 : n == 2 ? 2 : n % 100 >= 3 && n % 100 <= 10 ? 3 : n % 100 >= 11 ? 4 : 5)").unwrap();
        assert_eq!([0, 1, 2, 3, 11, 100, 102].map(|n| eval(&e, n)), [0, 1, 2, 3, 4, 5, 5]);
        let e = parse_expr("1 + 2 * 3 - 4").unwrap();
        assert_eq!(eval(&e, 0), 3);
    }

    #[test]
    fn template_conversion() {
        assert_eq!(braces_to_java("+{0} dB", &java_specs("+%.1f dB")), "+%1$.1f dB");
        assert_eq!(braces_to_java("{1} • {0}", &java_specs("%1$s • %2$s")), "%2$s • %1$s");
        assert_eq!(braces_to_java("{n} Lieder", &[]), "%1$d Lieder");
        assert_eq!(braces_to_java("100% {{x}}", &[]), "100%% {x}");
    }

    #[test]
    fn view_texts() {
        assert!(STRINGS.is_sorted_by_key(|s| s.0), "looked up by binary search");
        assert_eq!(fill("{1} • {0} {{x}}", &["a", "b"]), "b • a {x}");
        assert_eq!((&*tr("lbl_songs"), &*plural("fmt_song_count", 1)), ("Songs", "1 song"));
        set_ui_language("de");
        assert_eq!((&*tr("lbl_songs"), &*plural("fmt_song_count", 3)), ("Lieder", "3 Lieder"));
        set_ui_language("");
        assert_eq!(&*tr("no_such_key"), "no_such_key");
    }

    #[test]
    fn every_catalog_parses() {
        // Some original translations are (nearly) empty (lv, ar-rSA, vi, …): they fall back to
        // English, but they must still parse.
        let (mut n, mut full) = (0, 0);
        for lang in languages() {
            let c = catalog(lang).unwrap();
            assert!(c.plural_expr.is_some(), "{lang}: no plural rule");
            n += 1;
            full += usize::from(c.strings.len() > 50);
        }
        assert!(n > 40 && full > 40, "{n} catalogs, {full} with >50 strings");
    }

    #[test]
    fn localized_resolution() {
        let l = CatalogLocalizer::new("de-DE");
        assert_eq!(l.language(), "de");
        assert_eq!(Text::res("lbl_songs").resolve(&l), "Lieder");
        assert_eq!(Text::plural("fmt_song_count", 1).resolve(&l), "1 Lied");
        assert_eq!(Text::plural("fmt_song_count", 3).resolve(&l), "3 Lieder");
        assert_eq!(Text::fmt("fmt_db_pos", vec![1.25f64.into()]).resolve(&l), "+1.3 dB");
        // Keys only in the English resources fall back.
        let en = CatalogLocalizer::new("en");
        assert_eq!(Text::res("lbl_songs").resolve(&en), "Songs");
        let ru = CatalogLocalizer::new("ru");
        let five = Text::plural("fmt_song_count", 5).resolve(&ru);
        let two = Text::plural("fmt_song_count", 2).resolve(&ru);
        assert_ne!(five, two, "russian few/many forms differ");
        assert!(five.starts_with('5'));
    }
}
