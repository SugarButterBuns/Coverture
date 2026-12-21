//! `strings`: Android `strings.xml` (+ locales) -> gettext catalogs, a Slint `Str` global and Rust
//! key tables.

use crate::android_str::{self, Tok};
use crate::plural;
use crate::{Ctx, po_escape, slint_escape};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::Path;

pub const DOMAIN: &str = "coverture";

/// One `<string>` as parsed from a single file (before reference resolution).
#[derive(Clone, Debug)]
struct RawString {
    /// Decoded value, or the referenced name.
    value: String,
    reference: Option<String>,
    translatable: bool,
    formatted: Option<bool>,
}

#[derive(Default, Debug)]
struct ResFile {
    strings: BTreeMap<String, RawString>,
    /// name -> quantity -> decoded value
    plurals: BTreeMap<String, BTreeMap<String, String>>,
}

fn parse_file(path: &Path, force_untranslatable: bool) -> Result<ResFile, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let doc = roxmltree::Document::parse(&text).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut out = ResFile::default();
    for node in doc.root_element().children().filter(|n| n.is_element()) {
        let Some(name) = node.attribute("name") else { continue };
        match node.tag_name().name() {
            "string" => {
                let raw = android_str::raw_text(node);
                let reference = android_str::string_reference(&raw).map(str::to_owned);
                let value = android_str::decode(&raw);
                out.strings.insert(
                    name.to_owned(),
                    RawString {
                        value,
                        reference,
                        translatable: !force_untranslatable && node.attribute("translatable") != Some("false"),
                        formatted: node.attribute("formatted").map(|f| f != "false"),
                    },
                );
            }
            "plurals" => {
                let mut forms = BTreeMap::new();
                for item in node.children().filter(|n| n.has_tag_name("item")) {
                    if let Some(q) = item.attribute("quantity") {
                        forms.insert(q.to_owned(), android_str::decode(&android_str::raw_text(item)));
                    }
                }
                out.plurals.insert(name.to_owned(), forms);
            }
            _ => {}
        }
    }
    Ok(out)
}

/// Resolve `@string/` references within `file`, falling back to `base` (English).
fn resolve(file: &ResFile, base: Option<&BTreeMap<String, String>>, warnings: &mut Vec<String>) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for (name, s) in &file.strings {
        let mut cur = s;
        let mut seen = BTreeSet::new();
        let value = loop {
            match &cur.reference {
                None => break Some(cur.value.clone()),
                Some(r) => {
                    if !seen.insert(r.clone()) {
                        warnings.push(format!("reference cycle at {name}"));
                        break None;
                    }
                    if let Some(next) = file.strings.get(r) {
                        cur = next;
                    } else if let Some(v) = base.and_then(|b| b.get(r)) {
                        break Some(v.clone());
                    } else {
                        warnings.push(format!("unresolved reference @string/{r} in {name}"));
                        break None;
                    }
                }
            }
        };
        if let Some(v) = value {
            out.insert(name.clone(), v);
        }
    }
    out
}

/// English source entry.
struct SrcString {
    toks: Vec<Tok>,
    formatted: bool,
    translatable: bool,
}

struct SrcPlural {
    one: Vec<Tok>,
    other: Vec<Tok>,
}

/// Merges `overlay.tsv` (translations of strings 1.0 had only in English) into the parsed
/// locales. Done before region variants inherit their parent language, so they get these too.
fn apply_overlay(
    locales: &mut BTreeMap<String, (String, ResFile)>,
    src: &BTreeMap<String, SrcString>,
) -> Result<(), String> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("overlay.tsv");
    let text = std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    for (n, line) in text.lines().enumerate() {
        let line = line.trim_end_matches('\r');
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let at = || format!("{}:{}", path.display(), n + 1);
        let mut cols = line.splitn(3, '\t');
        let (Some(lang), Some(name), Some(value)) = (cols.next(), cols.next(), cols.next()) else {
            return Err(format!("{}: expected <language>\\t<name>\\t<text>", at()));
        };
        if !src.get(name).is_some_and(|s| s.translatable) {
            return Err(format!("{}: {name} is not a translatable English string", at()));
        }
        let (_, file) = locales.get_mut(lang).ok_or_else(|| format!("{}: unknown language {lang}", at()))?;
        let raw = RawString { value: value.to_owned(), reference: None, translatable: true, formatted: None };
        file.strings.insert(name.to_owned(), raw);
    }
    Ok(())
}

/// Map `values-<qualifier>` to a gettext/Slint language directory name.
pub fn lang_dir_name(qualifier: &str) -> Option<String> {
    let mut parts = qualifier.split('-');
    let lang = parts.next()?;
    if lang.is_empty() || !lang.chars().all(|c| c.is_ascii_lowercase()) || !(2..=3).contains(&lang.len()) {
        return None;
    }
    let lang = match lang {
        "in" => "id",
        "iw" => "he",
        "ji" => "yi",
        l => l,
    };
    let mut name = lang.to_owned();
    for p in parts {
        // Other qualifiers (night, v31, sw600dp, ...) are not languages.
        let region = p.strip_prefix('r').filter(|r| r.len() == 2 && r.chars().all(|c| c.is_ascii_uppercase()))?;
        name.push('_');
        name.push_str(region);
    }
    Some(name)
}

pub struct Stats {
    pub strings: usize,
    pub untranslatable: usize,
    pub plurals: usize,
    pub languages: Vec<String>,
    pub dropped: Vec<String>,
    pub renames: Vec<String>,
    pub per_lang: Vec<(String, usize, usize)>,
}

const SLINT_RESERVED: &[&str] = &[
    "if", "for", "return", "true", "false", "self", "parent", "root", "this", "in", "out", "in-out", "private",
    "public", "pure", "function", "callback", "property", "animate", "states", "transitions", "import", "export",
    "from", "as", "struct", "enum", "global", "component", "inherits", "changed", "init", "protected",
];

pub fn run(ctx: &Ctx) -> Result<Stats, String> {
    let res = &ctx.res;
    let mut warnings = Vec::new();

    // ---- English source ----
    let en = parse_file(&res.join("values/strings.xml"), false)?;
    let dnt = parse_file(&res.join("values/donottranslate.xml"), true)?;
    let mut en_all = ResFile::default();
    for (k, v) in en.strings.into_iter().chain(dnt.strings) {
        if en_all.strings.insert(k.clone(), v).is_some() {
            warnings.push(format!("duplicate string {k}"));
        }
    }
    en_all.plurals = en.plurals;
    for (k, v) in dnt.plurals {
        en_all.plurals.insert(k, v);
    }
    let en_values = resolve(&en_all, None, &mut warnings);

    let mut src: BTreeMap<String, SrcString> = BTreeMap::new();
    for (name, value) in &en_values {
        let raw = &en_all.strings[name];
        let formatted = raw.formatted.unwrap_or(true) && android_str::has_placeholders(value);
        src.insert(
            name.clone(),
            SrcString { toks: android_str::tokenize(value, formatted), formatted, translatable: raw.translatable },
        );
    }
    let mut src_pl: BTreeMap<String, SrcPlural> = BTreeMap::new();
    for (name, forms) in &en_all.plurals {
        let other = forms.get("other").ok_or_else(|| format!("plural {name} has no 'other' form"))?;
        let one = forms.get("one").unwrap_or(other);
        let one = android_str::tokenize(one, true);
        let other = android_str::tokenize(other, true);
        for f in [&one, &other] {
            if android_str::arg_set(f).iter().any(|&i| i > 0) {
                return Err(format!("plural {name} has more than the count placeholder"));
            }
        }
        src_pl.insert(name.clone(), SrcPlural { one, other });
    }

    // ---- Slint identifiers ----
    let mut idents: BTreeMap<String, String> = BTreeMap::new(); // android name -> slint ident
    let mut used: BTreeSet<String> = BTreeSet::new();
    let mut renames = Vec::new();
    for name in src.keys().chain(src_pl.keys()) {
        let norm = name.replace('_', "-");
        let valid_start = name.chars().next().is_some_and(|c| c.is_ascii_alphabetic());
        let ident = if !valid_start || SLINT_RESERVED.contains(&norm.as_str()) || used.contains(&norm) {
            let new = format!("s-{name}");
            renames.push(format!("{name} -> {new}"));
            new
        } else {
            name.clone()
        };
        if !used.insert(ident.replace('_', "-")) {
            return Err(format!("identifier collision for {name}"));
        }
        idents.insert(name.clone(), ident);
    }

    // ---- Locales ----
    // qualifier -> parsed file (only dirs that have a strings.xml and are language qualifiers).
    let mut locales: BTreeMap<String, (String, ResFile)> = BTreeMap::new(); // dir name -> (qualifier, file)
    let mut entries: Vec<_> = std::fs::read_dir(res).map_err(|e| e.to_string())?.filter_map(Result::ok).collect();
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let fname = e.file_name().to_string_lossy().into_owned();
        let Some(q) = fname.strip_prefix("values-") else { continue };
        let path = e.path().join("strings.xml");
        if !path.exists() {
            continue;
        }
        let Some(dir) = lang_dir_name(q) else {
            warnings.push(format!("skipping {fname}: not a language qualifier"));
            continue;
        };
        locales.insert(dir, (q.to_owned(), parse_file(&path, false)?));
    }
    apply_overlay(&mut locales, &src)?;

    let translations_dir = ctx.out.join("translations");
    let mut dropped = Vec::new();
    let mut per_lang = Vec::new();
    let mut languages = Vec::new();
    for (dir, (_q, file)) in &locales {
        let rule = plural::rule_for(dir).ok_or_else(|| format!("no plural rule for language {dir}"))?;
        // Android falls back from values-xx-rYY to values-xx for missing keys; Slint has no
        // fallback chain, so merge the parent language in.
        let parent = dir.split_once('_').map(|(l, _)| l.to_owned()).filter(|p| p != dir);
        let mut merged = ResFile::default();
        if let Some((_, pf)) = parent.as_ref().and_then(|p| locales.get(p)) {
            merged.strings = pf.strings.clone();
            merged.plurals = pf.plurals.clone();
        }
        for (k, v) in &file.strings {
            merged.strings.insert(k.clone(), v.clone());
        }
        for (k, v) in &file.plurals {
            merged.plurals.insert(k.clone(), v.clone());
        }
        let values = resolve(&merged, Some(&en_values), &mut warnings);

        let mut body = String::new();
        let mut n_str = 0;
        let mut n_pl = 0;
        // Entries sorted by name across strings and plurals.
        let mut names: BTreeSet<&String> = values.keys().collect();
        names.extend(merged.plurals.keys());
        for name in names {
            if let Some(value) = values.get(name) {
                let Some(s) = src.get(name) else {
                    warnings.push(format!("{dir}: string {name} not in English"));
                    continue;
                };
                if !s.translatable {
                    continue;
                }
                let toks = android_str::tokenize(value, s.formatted);
                if android_str::arg_set(&toks) != android_str::arg_set(&s.toks) {
                    dropped.push(format!("{dir}:{name}: {:?} vs English {:?}", value, en_values[name]));
                    continue;
                }
                let msgid = android_str::to_tr_format(&s.toks, false);
                let msgstr = android_str::to_tr_format(&toks, false);
                if msgstr.is_empty() {
                    continue;
                }
                let _ = write!(
                    body,
                    "\nmsgctxt \"{}\"\nmsgid \"{}\"\nmsgstr \"{}\"\n",
                    po_escape(name),
                    po_escape(&msgid),
                    po_escape(&msgstr)
                );
                n_str += 1;
            } else if let Some(forms) = merged.plurals.get(name) {
                let Some(sp) = src_pl.get(name) else {
                    warnings.push(format!("{dir}: plural {name} not in English"));
                    continue;
                };
                let mut msgstrs = Vec::new();
                let mut bad = None;
                for cat in rule.cats {
                    let Some(text) = forms.get(*cat).filter(|t| !t.is_empty()).or_else(|| forms.get("other")) else {
                        bad = Some(format!("missing '{cat}' and 'other'"));
                        break;
                    };
                    let toks = android_str::tokenize(text, true);
                    // A form may omit the count ("one song"), but must not add placeholders.
                    if android_str::arg_set(&toks).iter().any(|&i| i > 0) {
                        bad = Some(format!("{cat} form {text:?} has extra placeholders"));
                        break;
                    }
                    msgstrs.push(android_str::to_tr_format(&toks, true));
                }
                if let Some(why) = bad {
                    dropped.push(format!("{dir}:{name} (plural): {why}"));
                    continue;
                }
                if msgstrs.iter().any(String::is_empty) {
                    dropped.push(format!("{dir}:{name} (plural): empty form"));
                    continue;
                }
                let _ = write!(
                    body,
                    "\nmsgctxt \"{}\"\nmsgid \"{}\"\nmsgid_plural \"{}\"\n",
                    po_escape(name),
                    po_escape(&android_str::to_tr_format(&sp.one, true)),
                    po_escape(&android_str::to_tr_format(&sp.other, true)),
                );
                for (i, m) in msgstrs.iter().enumerate() {
                    let _ = writeln!(body, "msgstr[{i}] \"{}\"", po_escape(m));
                }
                n_pl += 1;
            }
        }
        let content = format!("{}{}", po_header(dir, rule.nplurals, rule.expr), body);
        ctx.write(&translations_dir.join(dir).join("LC_MESSAGES").join(format!("{DOMAIN}.po")), &content)?;
        per_lang.push((dir.clone(), n_str, n_pl));
        languages.push(dir.clone());
    }

    // ---- Template ----
    let mut pot = po_header("", 2, "(n != 1)");
    let mut names: BTreeSet<&String> = src.keys().collect();
    names.extend(src_pl.keys());
    for name in names {
        if let Some(s) = src.get(name) {
            if !s.translatable {
                continue;
            }
            let _ = write!(
                pot,
                "\nmsgctxt \"{}\"\nmsgid \"{}\"\nmsgstr \"\"\n",
                po_escape(name),
                po_escape(&android_str::to_tr_format(&s.toks, false))
            );
        } else if let Some(p) = src_pl.get(name) {
            let _ = write!(
                pot,
                "\nmsgctxt \"{}\"\nmsgid \"{}\"\nmsgid_plural \"{}\"\nmsgstr[0] \"\"\nmsgstr[1] \"\"\n",
                po_escape(name),
                po_escape(&android_str::to_tr_format(&p.one, true)),
                po_escape(&android_str::to_tr_format(&p.other, true))
            );
        }
    }
    ctx.write(&translations_dir.join(format!("{DOMAIN}.pot")), &pot)?;

    // ---- Slint global ----
    let mut sl = String::from(
        "// @generated by `cargo run -p resgen -- strings` from the original Android string resources.\n\
         // Do not edit; regenerate instead. Translations: ../../translations/<lang>/LC_MESSAGES/coverture.po\n\n\
         export global Str {\n",
    );
    for (name, s) in &src {
        let ident = &idents[name];
        let args: Vec<usize> = android_str::arg_set(&s.toks).into_iter().collect();
        let nparams = args.last().map_or(0, |m| m + 1);
        if nparams == 0 {
            if s.translatable {
                let _ = writeln!(
                    sl,
                    "    out property <string> {ident}: @tr(\"{}\" => \"{}\");",
                    slint_escape(name),
                    slint_escape(&android_str::to_tr_format(&s.toks, false))
                );
            } else {
                let text: String =
                    s.toks.iter().map(|t| if let Tok::Lit(l) = t { l.as_str() } else { "" }).collect();
                let _ = writeln!(sl, "    out property <string> {ident}: \"{}\";", slint_escape(&text));
            }
        } else {
            let params: Vec<String> = (0..nparams).map(|i| format!("a{i}: string")).collect();
            let body = if s.translatable {
                let call_args: String = (0..nparams).map(|i| format!(", a{i}")).collect();
                format!(
                    "@tr(\"{}\" => \"{}\"{call_args})",
                    slint_escape(name),
                    slint_escape(&android_str::to_tr_format(&s.toks, false))
                )
            } else {
                let parts: Vec<String> = s
                    .toks
                    .iter()
                    .map(|t| match t {
                        Tok::Lit(l) => format!("\"{}\"", slint_escape(l)),
                        Tok::Arg(i) => format!("a{i}"),
                    })
                    .collect();
                if parts.len() == 1 && parts[0].starts_with('a') {
                    // A lone argument: make sure the expression stays a string.
                    parts[0].clone()
                } else {
                    parts.join(" + ")
                }
            };
            let _ = writeln!(
                sl,
                "    public pure function {ident}({}) -> string {{ return {body}; }}",
                params.join(", ")
            );
        }
    }
    for (name, p) in &src_pl {
        let ident = &idents[name];
        let _ = writeln!(
            sl,
            "    public pure function {ident}(n: int) -> string {{ return @tr(\"{}\" => \"{}\" | \"{}\" % n); }}",
            slint_escape(name),
            slint_escape(&android_str::to_tr_format(&p.one, true)),
            slint_escape(&android_str::to_tr_format(&p.other, true))
        );
    }
    sl.push_str("}\n");
    ctx.write(&ctx.out.join("ui/generated/strings.slint"), &sl)?;

    // ---- Rust tables ----
    let mut rs = String::from(
        "// @generated by `cargo run -p resgen -- strings`. Do not edit.\n\n\
         /// (Android resource name, English text) for every string, translatable or not. Text is in\n\
         /// Slint `@tr` format syntax: `{0}`, `{1}`... for the Java format arguments, braces doubled.\n",
    );
    rs.push_str("pub const STRINGS: &[(&str, &str)] = &[\n");
    for (name, s) in &src {
        let _ = writeln!(rs, "    ({name:?}, {:?}),", android_str::to_tr_format(&s.toks, false));
    }
    rs.push_str("];\n\n/// (Android plural name, English `one` form, English `other` form); `{n}` is the count.\n");
    rs.push_str("pub const PLURALS: &[(&str, &str, &str)] = &[\n");
    for (name, p) in &src_pl {
        let _ = writeln!(
            rs,
            "    ({name:?}, {:?}, {:?}),",
            android_str::to_tr_format(&p.one, true),
            android_str::to_tr_format(&p.other, true)
        );
    }
    rs.push_str("];\n\n/// Bundled translation names (directories under `translations/`), for\n/// `slint::select_bundled_translation`. English is the source language and is not listed.\n");
    rs.push_str("pub const LANGUAGES: &[&str] = &[\n");
    for l in &languages {
        let _ = writeln!(rs, "    {l:?},");
    }
    rs.push_str("];\n");
    ctx.write(&ctx.out.join("src/generated/string_keys.rs"), &rs)?;

    for w in &warnings {
        eprintln!("warning: {w}");
    }
    for d in &dropped {
        eprintln!("warning: dropped translation {d}");
    }
    Ok(Stats {
        strings: src.values().filter(|s| s.translatable).count(),
        untranslatable: src.values().filter(|s| !s.translatable).count(),
        plurals: src_pl.len(),
        languages,
        dropped,
        renames,
        per_lang,
    })
}

fn po_header(lang: &str, nplurals: usize, expr: &str) -> String {
    let mut h = String::new();
    let _ = writeln!(
        h,
        "# Coverture translations{}.\n# @generated by `cargo run -p resgen -- strings` from the original Android string resources. Do not edit.",
        if lang.is_empty() { " template".to_owned() } else { format!(" ({lang})") }
    );
    h.push_str("msgid \"\"\nmsgstr \"\"\n");
    h.push_str("\"Project-Id-Version: coverture\\n\"\n");
    let _ = writeln!(h, "\"Language: {lang}\\n\"");
    h.push_str("\"MIME-Version: 1.0\\n\"\n");
    h.push_str("\"Content-Type: text/plain; charset=UTF-8\\n\"\n");
    h.push_str("\"Content-Transfer-Encoding: 8bit\\n\"\n");
    let _ = writeln!(h, "\"Plural-Forms: nplurals={nplurals}; plural={expr};\\n\"");
    h
}
