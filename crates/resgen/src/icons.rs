//! `icons`: Android vector drawables -> SVG (`ui/icons/<name>.svg`).

use crate::Ctx;
use crate::colors::{self, ColorTable};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

const ANDROID: &str = "http://schemas.android.com/apk/res/android";

/// Drawables whose own colours are kept (artwork), even if they use a single colour.
const ARTWORK: &[&str] = &["ic_coverture_logo", "ic_launcher_background", "ic_launcher_foreground"];

pub struct Stats {
    pub written: Vec<String>,
    pub mono: usize,
    pub multi: Vec<String>,
    pub notes: Vec<String>,
}

fn attr<'a>(n: roxmltree::Node<'a, '_>, name: &str) -> Option<&'a str> {
    n.attribute((ANDROID, name))
}

fn num(n: roxmltree::Node, name: &str, default: f64) -> f64 {
    attr(n, name).and_then(|v| v.trim().parse().ok()).unwrap_or(default)
}

/// "24dp" -> 24
fn dimension(v: &str) -> Option<f64> {
    v.trim().trim_end_matches(|c: char| c.is_ascii_alphabetic()).parse().ok()
}

fn fmt_num(v: f64) -> String {
    let s = format!("{:.6}", v);
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s == "-0" { "0".into() } else { s.into() }
}

fn xml_attr_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// What a paint attribute refers to.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Paint {
    None,
    /// ARGB
    Color(u32),
    /// Theme attribute name (e.g. `colorControlNormal`) or unresolvable reference.
    Theme(String),
}

struct Converter<'a> {
    colors: &'a ColorTable,
    theme: &'a BTreeMap<String, u32>,
    mono: bool,
    clip_counter: usize,
    notes: Vec<String>,
}

impl Converter<'_> {
    fn paint(&self, v: Option<&str>) -> Paint {
        let Some(v) = v.map(str::trim) else { return Paint::None };
        if let Some(a) = v.strip_prefix("?attr/").or_else(|| v.strip_prefix("?android:attr/")).or_else(|| v.strip_prefix('?')) {
            return Paint::Theme(a.to_owned());
        }
        match self.colors.resolve(v) {
            Some(0) => Paint::None,
            Some(c) if c >> 24 == 0 => Paint::None,
            Some(c) => Paint::Color(c),
            None => Paint::Theme(v.to_owned()),
        }
    }

    /// (rgb hex, opacity) for a paint, or None for no paint.
    fn resolve_paint(&mut self, p: &Paint, file: &str) -> Option<(String, f64)> {
        match p {
            Paint::None => None,
            _ if self.mono => {
                let a = if let Paint::Color(c) = p { (c >> 24) as f64 / 255.0 } else { 1.0 };
                Some(("#FFFFFF".into(), a))
            }
            Paint::Color(c) => Some((format!("#{:06X}", c & 0xFF_FFFF), (c >> 24) as f64 / 255.0)),
            Paint::Theme(t) => {
                // Material attribute names -> M3 scheme roles (blue light scheme as the default).
                let role = match t.as_str() {
                    "colorSurfaceInverse" => "inverseSurface".to_owned(),
                    "colorOnSurfaceInverse" => "inverseOnSurface".to_owned(),
                    "colorPrimaryInverse" => "inversePrimary".to_owned(),
                    "colorControlNormal" => "onSurfaceVariant".to_owned(),
                    other => {
                        let r = other.strip_prefix("color").unwrap_or(other);
                        let mut c = r.chars();
                        c.next().map(|f| f.to_ascii_lowercase().to_string() + c.as_str()).unwrap_or_default()
                    }
                };
                let c = self.theme.get(&role).copied().unwrap_or_else(|| {
                    self.notes.push(format!("{file}: unknown colour {t}, using #FFFFFF"));
                    0xFFFF_FFFF
                });
                self.notes.push(format!("{file}: {t} -> blue light scheme {role} #{:06X}", c & 0xFF_FFFF));
                Some((format!("#{:06X}", c & 0xFF_FFFF), (c >> 24) as f64 / 255.0))
            }
        }
    }

    fn collect_paints(&self, n: roxmltree::Node, out: &mut BTreeSet<Paint>) {
        for d in n.descendants().filter(|d| d.has_tag_name("path")) {
            let fill = self.paint(attr(d, "fillColor"));
            if fill != Paint::None {
                out.insert(norm_paint(fill));
            }
            let stroke = self.paint(attr(d, "strokeColor"));
            if stroke != Paint::None && num(d, "strokeWidth", 0.0) > 0.0 {
                out.insert(norm_paint(stroke));
            }
        }
    }

    fn children(&mut self, n: roxmltree::Node, file: &str, depth: usize, out: &mut String) {
        let pad = "  ".repeat(depth);
        let mut open_clips = 0;
        for c in n.children().filter(|c| c.is_element()) {
            match c.tag_name().name() {
                "path" => self.path(c, file, &pad, out),
                "group" => {
                    let px = num(c, "pivotX", 0.0);
                    let py = num(c, "pivotY", 0.0);
                    let tx = num(c, "translateX", 0.0);
                    let ty = num(c, "translateY", 0.0);
                    let rot = num(c, "rotation", 0.0);
                    let sx = num(c, "scaleX", 1.0);
                    let sy = num(c, "scaleY", 1.0);
                    // Android: M = T(translate + pivot) * R(rotation) * S(scale) * T(-pivot)
                    let mut t = Vec::new();
                    if tx + px != 0.0 || ty + py != 0.0 {
                        t.push(format!("translate({} {})", fmt_num(tx + px), fmt_num(ty + py)));
                    }
                    if rot != 0.0 {
                        t.push(format!("rotate({})", fmt_num(rot)));
                    }
                    if sx != 1.0 || sy != 1.0 {
                        t.push(format!("scale({} {})", fmt_num(sx), fmt_num(sy)));
                    }
                    if (px != 0.0 || py != 0.0) && !(rot == 0.0 && sx == 1.0 && sy == 1.0) {
                        t.push(format!("translate({} {})", fmt_num(-px), fmt_num(-py)));
                    } else if px != 0.0 || py != 0.0 {
                        // No rotation/scale: pivot cancels out.
                        t.clear();
                        if tx != 0.0 || ty != 0.0 {
                            t.push(format!("translate({} {})", fmt_num(tx), fmt_num(ty)));
                        }
                    }
                    if t.is_empty() {
                        let _ = writeln!(out, "{pad}<g>");
                    } else {
                        let _ = writeln!(out, "{pad}<g transform=\"{}\">", t.join(" "));
                    }
                    self.children(c, file, depth + 1, out);
                    let _ = writeln!(out, "{pad}</g>");
                }
                "clip-path" => {
                    // Clips everything drawn after it in this group.
                    let id = format!("clip{}", self.clip_counter);
                    self.clip_counter += 1;
                    let d = attr(c, "pathData").unwrap_or("");
                    let _ = writeln!(
                        out,
                        "{pad}<clipPath id=\"{id}\"><path d=\"{}\"/></clipPath>",
                        xml_attr_escape(&normalize_path(d))
                    );
                    let _ = writeln!(out, "{pad}<g clip-path=\"url(#{id})\">");
                    open_clips += 1;
                }
                other => self.notes.push(format!("{file}: ignored <{other}>")),
            }
        }
        for _ in 0..open_clips {
            let _ = writeln!(out, "{pad}</g>");
        }
    }

    fn path(&mut self, p: roxmltree::Node, file: &str, pad: &str, out: &mut String) {
        let d = attr(p, "pathData").unwrap_or("");
        for t in ["trimPathStart", "trimPathEnd", "trimPathOffset"] {
            if attr(p, t).is_some() {
                self.notes.push(format!("{file}: ignored {t}"));
            }
        }
        let mut a = format!("<path d=\"{}\"", xml_attr_escape(&normalize_path(d)));
        let fill = self.paint(attr(p, "fillColor"));
        match self.resolve_paint(&fill, file) {
            None => a.push_str(" fill=\"none\""),
            Some((c, op)) => {
                let _ = write!(a, " fill=\"{c}\"");
                let op = op * num(p, "fillAlpha", 1.0);
                if op < 1.0 {
                    let _ = write!(a, " fill-opacity=\"{}\"", fmt_num(op));
                }
                if attr(p, "fillType") == Some("evenOdd") {
                    a.push_str(" fill-rule=\"evenodd\"");
                }
            }
        }
        let width = num(p, "strokeWidth", 0.0);
        let stroke = self.paint(attr(p, "strokeColor"));
        if width > 0.0
            && let Some((c, op)) = self.resolve_paint(&stroke, file)
        {
            let _ = write!(a, " stroke=\"{c}\" stroke-width=\"{}\"", fmt_num(width));
            let op = op * num(p, "strokeAlpha", 1.0);
            if op < 1.0 {
                let _ = write!(a, " stroke-opacity=\"{}\"", fmt_num(op));
            }
            if let Some(cap) = attr(p, "strokeLineCap") {
                let _ = write!(a, " stroke-linecap=\"{cap}\"");
            }
            if let Some(join) = attr(p, "strokeLineJoin") {
                let _ = write!(a, " stroke-linejoin=\"{join}\"");
            }
            if let Some(m) = attr(p, "strokeMiterLimit") {
                let _ = write!(a, " stroke-miterlimit=\"{}\"", xml_attr_escape(m));
            }
        }
        let _ = writeln!(out, "{pad}{a}/>");
    }

    fn vector(&mut self, v: roxmltree::Node, file: &str) -> Result<String, String> {
        let vw = num(v, "viewportWidth", f64::NAN);
        let vh = num(v, "viewportHeight", f64::NAN);
        if vw.is_nan() || vh.is_nan() {
            return Err(format!("{file}: missing viewport size"));
        }
        let w = attr(v, "width").and_then(dimension).unwrap_or(vw);
        let h = attr(v, "height").and_then(dimension).unwrap_or(vh);
        let mut out = String::new();
        let _ = writeln!(
            out,
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{}\" height=\"{}\" viewBox=\"0 0 {} {}\">",
            fmt_num(w),
            fmt_num(h),
            fmt_num(vw),
            fmt_num(vh)
        );
        let alpha = num(v, "alpha", 1.0);
        let depth = if alpha < 1.0 {
            let _ = writeln!(out, "  <g opacity=\"{}\">", fmt_num(alpha));
            2
        } else {
            1
        };
        self.children(v, file, depth, &mut out);
        if alpha < 1.0 {
            out.push_str("  </g>\n");
        }
        out.push_str("</svg>\n");
        Ok(out)
    }
}

/// Theme attributes and white/black all count as "the icon colour" for monochrome detection.
fn norm_paint(p: Paint) -> Paint {
    match p {
        Paint::Color(c) => Paint::Color(c | 0xFF00_0000),
        p => p,
    }
}

fn normalize_path(d: &str) -> String {
    d.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn run(ctx: &Ctx) -> Result<Stats, String> {
    let colors = ColorTable::new(colors::load_dir(&ctx.res.join("values"))?);
    let theme = crate::palettes::blue_light(&ctx.res)?;
    let dir = ctx.res.join("drawable");
    let mut files: Vec<_> = std::fs::read_dir(&dir)
        .map_err(|e| format!("{}: {e}", dir.display()))?
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "xml"))
        .collect();
    files.sort();
    let out_dir = ctx.out.join("ui/icons");
    let mut stats = Stats { written: vec![], mono: 0, multi: vec![], notes: vec![] };
    for f in files {
        let name = f.file_stem().unwrap().to_string_lossy().into_owned();
        let text = std::fs::read_to_string(&f).map_err(|e| format!("{}: {e}", f.display()))?;
        let doc = roxmltree::Document::parse(&text).map_err(|e| format!("{}: {e}", f.display()))?;
        let root = doc.root_element();
        // (output name, vector node)
        let mut vectors = Vec::new();
        match root.tag_name().name() {
            "vector" => vectors.push((name.clone(), root)),
            "animation-list" => {
                // The playing indicator: drawn as rectangles by `PlayingBars` (components/cover.slint).
                stats.notes.push(format!("{name}: skipped (animation-list, drawn by the UI itself)"));
            }
            "animated-vector" => {
                stats.notes.push(format!("{name}: skipped (animated-vector; its static start frame is invisible)"));
            }
            _ => {}
        }
        for (out_name, v) in vectors {
            let mut paints = BTreeSet::new();
            let probe = Converter { colors: &colors, theme: &theme, mono: true, clip_counter: 0, notes: vec![] };
            probe.collect_paints(v, &mut paints);
            let mono = !ARTWORK.contains(&name.as_str()) && paints.len() <= 1;
            let mut conv = Converter { colors: &colors, theme: &theme, mono, clip_counter: 0, notes: vec![] };
            let svg = conv.vector(v, &out_name)?;
            if mono {
                stats.mono += 1;
            } else {
                stats.multi.push(out_name.clone());
            }
            stats.notes.extend(conv.notes);
            ctx.write(&out_dir.join(format!("{out_name}.svg")), &svg)?;
            stats.written.push(out_name);
        }
    }
    stats.notes.sort();
    stats.notes.dedup();
    Ok(stats)
}
