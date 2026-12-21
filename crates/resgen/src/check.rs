//! `check`: validate generated outputs with the same parsers Slint uses (rspolib for .po, resvg
//! for SVG) plus our own consistency checks.

use crate::Ctx;
use crate::plural::{self, eval};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// `{0}`, `{n}` placeholders of a Slint format string (escaped braces skipped).
fn placeholders(s: &str) -> Result<BTreeSet<String>, String> {
    let mut out = BTreeSet::new();
    let b: Vec<char> = s.chars().collect();
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            '{' if b.get(i + 1) == Some(&'{') => i += 2,
            '}' if b.get(i + 1) == Some(&'}') => i += 2,
            '}' => return Err(format!("unescaped '}}' in {s:?}")),
            '{' => {
                let end = b[i..].iter().position(|&c| c == '}').ok_or_else(|| format!("unterminated '{{' in {s:?}"))?;
                let arg: String = b[i + 1..i + end].iter().collect();
                if arg != "n" && arg.parse::<u16>().is_err() {
                    return Err(format!("bad placeholder {{{arg}}} in {s:?}"));
                }
                out.insert(arg);
                i += end + 1;
            }
            _ => i += 1,
        }
    }
    Ok(out)
}

struct Catalog {
    nplurals: usize,
    /// msgctxt -> (msgid, msgid_plural, msgstr forms)
    entries: BTreeMap<String, (String, Option<String>, Vec<String>)>,
}

fn load_po(path: &Path) -> Result<Catalog, String> {
    let file = rspolib::pofile(path).map_err(|e| format!("{}: rspolib: {e}", path.display()))?;
    let pf = file.metadata.get("Plural-Forms").ok_or_else(|| format!("{}: no Plural-Forms", path.display()))?;
    // Same extraction as i-slint-compiler's TranslationsBuilder.
    let expr = pf
        .split(';')
        .find_map(|e| e.split_once('=').filter(|(k, _)| k.trim() == "plural").map(|(_, v)| v))
        .ok_or_else(|| format!("{}: no plural= in Plural-Forms", path.display()))?;
    let nplurals: usize = pf
        .split(';')
        .find_map(|e| e.split_once('=').filter(|(k, _)| k.trim() == "nplurals").map(|(_, v)| v.trim()))
        .and_then(|v| v.parse().ok())
        .ok_or_else(|| format!("{}: bad nplurals", path.display()))?;
    for n in 0..=1000 {
        let idx = eval::eval(expr, n).map_err(|e| format!("{}: plural expression {expr:?}: {e}", path.display()))?;
        if idx >= nplurals {
            return Err(format!("{}: plural({n}) = {idx} >= nplurals {nplurals}", path.display()));
        }
    }
    let mut entries = BTreeMap::new();
    for e in &file.entries {
        let ctx = e.msgctxt.clone().ok_or_else(|| format!("{}: entry {:?} without msgctxt", path.display(), e.msgid))?;
        let forms = if e.msgid_plural.is_some() {
            if e.msgstr_plural.len() != nplurals {
                return Err(format!(
                    "{}: {ctx}: {} plural forms, expected {nplurals}",
                    path.display(),
                    e.msgstr_plural.len()
                ));
            }
            e.msgstr_plural.clone()
        } else {
            vec![e.msgstr.clone().unwrap_or_default()]
        };
        if entries.insert(ctx.clone(), (e.msgid.clone(), e.msgid_plural.clone(), forms)).is_some() {
            return Err(format!("{}: duplicate msgctxt {ctx}", path.display()));
        }
    }
    Ok(Catalog { nplurals, entries })
}

pub fn run(ctx: &Ctx) -> Result<(), String> {
    let mut errors = Vec::new();

    // ---- .po / .pot ----
    let tdir = ctx.out.join("translations");
    let pot = load_po(&tdir.join("coverture.pot"))?;
    let mut langs = 0;
    let mut entries = 0;
    let mut dirs: Vec<_> = std::fs::read_dir(&tdir).map_err(|e| e.to_string())?.filter_map(Result::ok).collect();
    dirs.sort_by_key(|d| d.file_name());
    for d in dirs {
        let path = d.path().join("LC_MESSAGES/coverture.po");
        if !path.exists() {
            continue;
        }
        let lang = d.file_name().to_string_lossy().into_owned();
        let cat = match load_po(&path) {
            Ok(c) => c,
            Err(e) => {
                errors.push(e);
                continue;
            }
        };
        langs += 1;
        match plural::rule_for(&lang) {
            Some(r) if r.nplurals == cat.nplurals => {}
            _ => errors.push(format!("{lang}: nplurals does not match the plural table")),
        }
        for (key, (msgid, msgid_plural, forms)) in &cat.entries {
            entries += 1;
            let Some((pid, pplural, _)) = pot.entries.get(key) else {
                errors.push(format!("{lang}: {key} not in template"));
                continue;
            };
            if pid != msgid || pplural != msgid_plural {
                errors.push(format!("{lang}: {key}: msgid differs from template"));
            }
            let allowed = match placeholders(msgid) {
                Ok(mut p) => {
                    if let Some(pl) = msgid_plural {
                        p.extend(placeholders(pl).unwrap_or_default());
                    }
                    p
                }
                Err(e) => {
                    errors.push(format!("{lang}: {key}: {e}"));
                    continue;
                }
            };
            for f in forms {
                match placeholders(f) {
                    Ok(p) if p.is_subset(&allowed) && (msgid_plural.is_some() || p == allowed) => {}
                    Ok(p) => errors.push(format!("{lang}: {key}: placeholders {p:?} vs {allowed:?}")),
                    Err(e) => errors.push(format!("{lang}: {key}: {e}")),
                }
                if f.is_empty() {
                    errors.push(format!("{lang}: {key}: empty msgstr"));
                }
            }
        }
    }
    println!(
        "check: {} template entries, {langs} catalogs / {entries} translated entries parsed with rspolib",
        pot.entries.len()
    );

    // ---- SVG ----
    let idir = ctx.out.join("ui/icons");
    let mut svgs: Vec<_> = std::fs::read_dir(&idir)
        .map_err(|e| format!("{}: {e}", idir.display()))?
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "svg"))
        .collect();
    svgs.sort();
    let mut ok = 0;
    for p in &svgs {
        let name = p.file_name().unwrap().to_string_lossy().into_owned();
        let data = std::fs::read(p).map_err(|e| e.to_string())?;
        let tree = match resvg::usvg::Tree::from_data(&data, &resvg::usvg::Options::default()) {
            Ok(t) => t,
            Err(e) => {
                errors.push(format!("{name}: usvg: {e}"));
                continue;
            }
        };
        let size = tree.size();
        let scale = 4.0;
        let (w, h) = ((size.width() * scale).ceil() as u32, (size.height() * scale).ceil() as u32);
        let Some(mut pix) = resvg::tiny_skia::Pixmap::new(w.max(1), h.max(1)) else {
            errors.push(format!("{name}: bad size"));
            continue;
        };
        resvg::render(&tree, resvg::tiny_skia::Transform::from_scale(scale, scale), &mut pix.as_mut());
        let painted = pix.pixels().iter().filter(|c| c.alpha() > 0).count();
        if painted == 0 {
            errors.push(format!("{name}: renders nothing"));
            continue;
        }
        let text = String::from_utf8_lossy(&data);
        let mono = !text.contains("=\"#") || text.matches("=\"#").count() == text.matches("=\"#FFFFFF\"").count();
        if mono {
            let off = pix.pixels().iter().filter(|c| c.alpha() > 8).map(|c| c.demultiply()).find(|c| {
                c.red() < 250 || c.green() < 250 || c.blue() < 250
            });
            if let Some(c) = off {
                errors.push(format!("{name}: monochrome icon renders a non-white pixel {c:?}"));
                continue;
            }
        }
        ok += 1;
    }
    println!("check: {ok}/{} SVGs rendered with resvg", svgs.len());

    if errors.is_empty() {
        println!("check: OK");
        Ok(())
    } else {
        for e in &errors {
            eprintln!("check error: {e}");
        }
        Err(format!("{} check errors", errors.len()))
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn placeholder_parse() {
        let p = super::placeholders("{{x}} {0} {n} 100%").unwrap();
        assert_eq!(p.into_iter().collect::<Vec<_>>(), ["0", "n"]);
        assert!(super::placeholders("a } b").is_err());
    }
}
