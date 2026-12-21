//! Android colour resources and colour literal parsing.

use std::collections::BTreeMap;
use std::path::Path;

/// Parse `#RGB`, `#ARGB`, `#RRGGBB`, `#AARRGGBB` into ARGB.
pub fn parse_literal(s: &str) -> Option<u32> {
    let h = s.trim().strip_prefix('#')?;
    if !h.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let v = u32::from_str_radix(h, 16).ok()?;
    let nib = |x: u32| x * 0x11;
    Some(match h.len() {
        3 => 0xFF00_0000 | nib((v >> 8) & 0xF) << 16 | nib((v >> 4) & 0xF) << 8 | nib(v & 0xF),
        4 => nib((v >> 12) & 0xF) << 24 | nib((v >> 8) & 0xF) << 16 | nib((v >> 4) & 0xF) << 8 | nib(v & 0xF),
        6 => 0xFF00_0000 | v,
        8 => v,
        _ => return None,
    })
}

/// `<color>` resources of one `values*` directory, in document order per file (files sorted).
pub fn load_dir(dir: &Path) -> Result<Vec<(String, String)>, String> {
    let mut files: Vec<_> = std::fs::read_dir(dir)
        .map_err(|e| format!("{}: {e}", dir.display()))?
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "xml"))
        .collect();
    files.sort();
    let mut out = Vec::new();
    for f in files {
        let text = std::fs::read_to_string(&f).map_err(|e| format!("{}: {e}", f.display()))?;
        let doc = roxmltree::Document::parse(&text).map_err(|e| format!("{}: {e}", f.display()))?;
        for n in doc.root_element().children().filter(|n| n.has_tag_name("color")) {
            if let Some(name) = n.attribute("name") {
                out.push((name.to_owned(), n.text().unwrap_or("").trim().to_owned()));
            }
        }
    }
    Ok(out)
}

pub struct ColorTable {
    raw: BTreeMap<String, String>,
}

impl ColorTable {
    pub fn new(entries: impl IntoIterator<Item = (String, String)>) -> Self {
        Self { raw: entries.into_iter().collect() }
    }

    /// Resolve a colour value: literal, `@color/x` (recursively), `@android:color/white|black|transparent`.
    pub fn resolve(&self, value: &str) -> Option<u32> {
        let mut v = value.trim().to_owned();
        for _ in 0..16 {
            if let Some(c) = parse_literal(&v) {
                return Some(c);
            }
            match v.as_str() {
                "@android:color/white" => return Some(0xFFFF_FFFF),
                "@android:color/black" => return Some(0xFF00_0000),
                "@android:color/transparent" => return Some(0),
                _ => {}
            }
            let name = v.strip_prefix("@color/")?;
            v = self.raw.get(name)?.clone();
        }
        None
    }
}
