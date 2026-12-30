//! Text: fonts, shaping, wrapping and eliding (parley: bidi, complex scripts, system fallback).
//!
//! Layouts are kept while they are used, keyed by everything that shapes them, so drawing the
//! same frame again costs a hash lookup per text.

use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::rc::Rc;
use std::sync::Arc;

use parley::fontique;
use parley::style::{
    FontFamily, FontFamilyName, FontWeight, GenericFamily, LineHeight, OverflowWrap, StyleProperty, TextWrapMode,
};
use parley::{Alignment, AlignmentOptions, FontContext, FontData, Layout, LayoutContext, PositionedLayoutItem};
use skrifa::instance::{LocationRef, Size};
use skrifa::metrics::GlyphMetrics;
use skrifa::raw::TableProvider as _;
use skrifa::{FontRef, GlyphId, MetadataProvider as _};

use crate::types::SharedString;

/// Which typeface a text asks for first; the system fonts cover what it lacks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Family {
    /// The registered interface font ([`set_ui_family`]).
    #[default]
    Ui,
    Monospace,
    Named(&'static str),
}

/// A text appearance, in logical pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextStyle {
    pub size: f32,
    pub weight: u16,
    /// Letter spacing.
    pub spacing: f32,
    /// The design's line height, for sizing rows (glyph lines use the font's own height).
    pub line: f32,
    pub family: Family,
}

impl TextStyle {
    pub const fn new(size: f32, weight: u16) -> Self {
        Self { size, weight, spacing: 0.0, line: size * 1.4, family: Family::Ui }
    }
    pub const fn with_family(self, family: Family) -> Self {
        Self { family, ..self }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Align {
    #[default]
    Left,
    Center,
    Right,
}

/// Glyphs of one font at one size. Positions are physical pixels from the layout's top left.
pub struct GlyphRun {
    pub font: FontData,
    pub size: f32,
    pub coords: Vec<i16>,
    /// Slant in degrees for a font without an italic face.
    pub skew: Option<f32>,
    pub embolden: bool,
    pub glyphs: Vec<Glyph>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Glyph {
    pub id: u16,
    pub x: f32,
    pub y: f32,
}

/// A shaped text. `width` and `height` are logical pixels.
pub struct TextLayout {
    pub width: f32,
    pub height: f32,
    pub lines: usize,
    pub elided: bool,
    /// What is shown (for tests and tools): the text, cut where it was elided.
    pub text: SharedString,
    pub runs: Vec<GlyphRun>,
}

/// How a text fills its box.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Wrap {
    /// One line as long as it needs.
    None,
    /// One line, ending in "…" when it is wider than this.
    Elide(f32),
    /// Several lines no wider than this, aligned in it.
    Words(f32, Align),
}

#[derive(PartialEq, Eq, Hash)]
struct Key {
    text: SharedString,
    size: u32,
    spacing: u32,
    weight: u16,
    family: Family,
    wrap: (u8, u32, Align),
    scale: u32,
}

impl Key {
    fn new(text: &SharedString, s: &TextStyle, wrap: Wrap, scale: f32) -> Self {
        let wrap = match wrap {
            Wrap::None => (0, 0, Align::Left),
            Wrap::Elide(w) => (1, w.to_bits(), Align::Left),
            Wrap::Words(w, a) => (2, w.to_bits(), a),
        };
        Key {
            text: text.clone(),
            size: s.size.to_bits(),
            spacing: s.spacing.to_bits(),
            weight: s.weight,
            family: s.family,
            wrap,
            scale: scale.to_bits(),
        }
    }
}

struct Cached {
    layout: Rc<TextLayout>,
    used: u64,
}

pub(crate) struct TextSystem {
    pub fonts: FontContext,
    pub layouts: LayoutContext<()>,
    ui_family: String,
    ratios: HashMap<(Family, u16), Option<f32>>,
    cache: HashMap<Key, Cached>,
    frame: u64,
}

#[cfg(not(target_os = "android"))]
fn font_context() -> FontContext {
    FontContext::new()
}

/// Android lists its fonts per script in `fonts.xml`. fontique uses only the entries that also
/// carry a PostScript name, so titles in the scripts below, and symbols, would be empty boxes.
#[cfg(target_os = "android")]
fn font_context() -> FontContext {
    let mut fonts = FontContext::new();
    let c = &mut fonts.collection;
    for (script, family) in android::SCRIPTS {
        if let Some(id) = c.family_id(family) {
            c.append_fallbacks(fontique::Script::from_bytes(**script), std::iter::once(id));
        }
    }
    // Two files with the same family name: only one of them would be found under it.
    for (file, name) in android::SYMBOLS {
        if let Ok(data) = std::fs::read(file) {
            let info = fontique::FontInfoOverride { family_name: Some(name), ..Default::default() };
            c.register_fonts(fontique::Blob::from(data), Some(info));
        }
    }
    fonts
}

#[cfg(target_os = "android")]
mod android {
    pub const SYMBOLS: &[(&str, &str)] = &[
        ("/system/fonts/NotoSansSymbols-Regular-Subsetted.ttf", super::SYMBOLS[0]),
        ("/system/fonts/NotoSansSymbols-Regular-Subsetted2.ttf", super::SYMBOLS[1]),
    ];
    /// The entries of `fonts.xml` (Android 17) without a PostScript name.
    pub const SCRIPTS: &[(&[u8; 4], &str)] = &[
        (b"Hebr", "Noto Sans Hebrew"),
        (b"Gujr", "Noto Sans Gujarati"),
        (b"Laoo", "Noto Sans Lao"),
        (b"Mymr", "Noto Sans Myanmar"),
        (b"Ahom", "Noto Sans Ahom"),
        (b"Cans", "Noto Sans Canadian Aboriginal"),
        (b"Cakm", "Noto Sans Chakma"),
        (b"Cher", "Noto Sans Cherokee"),
        (b"Elba", "Noto Sans Elbasan"),
        (b"Java", "Noto Sans Javanese"),
        (b"Osge", "Noto Sans Osage"),
        (b"Tfng", "Noto Sans Tifinagh"),
        (b"Hluw", "Noto Sans Anatolian Hieroglyphs"),
        (b"Bass", "Noto Sans Bassa Vah"),
        (b"Bhks", "Noto Sans Bhaiksuki"),
        (b"Hatr", "Noto Sans Hatran"),
        (b"Lina", "Noto Sans Linear A"),
        (b"Mani", "Noto Sans Manichaean"),
        (b"Marc", "Noto Sans Marchen"),
        (b"Merc", "Noto Sans Meroitic"),
        (b"Plrd", "Noto Sans Miao"),
        (b"Mroo", "Noto Sans Mro"),
        (b"Mult", "Noto Sans Multani"),
        (b"Nbat", "Noto Sans Nabataean"),
        (b"Newa", "Noto Sans Newa"),
        (b"Narb", "Noto Sans Old North Arabian"),
        (b"Perm", "Noto Sans Old Permic"),
        (b"Hmng", "Noto Sans Pahawh Hmong"),
        (b"Palm", "Noto Sans Palmyrene"),
        (b"Pauc", "Noto Sans Pau Cin Hau"),
        (b"Shrd", "Noto Sans Sharada"),
        (b"Sora", "Noto Sans Sora Sompeng"),
        (b"Gong", "Noto Sans Gunjala Gondi"),
        (b"Rohg", "Noto Sans Hanifi Rohingya"),
        (b"Khoj", "Noto Sans Khojki"),
        (b"Gonm", "Noto Sans Masaram Gondi"),
        (b"Wcho", "Noto Sans Wancho"),
        (b"Wara", "Noto Sans Warang Citi"),
        (b"Gran", "Noto Sans Grantha"),
        (b"Modi", "Noto Sans Modi"),
        (b"Dogr", "Noto Serif Dogra"),
    ];
}

/// Families for characters of no script (stars, arrows, "𝗙𝗜𝗡𝗡"), registered on Android.
const SYMBOLS: [&str; 2] = ["Coverture Symbols", "Coverture Symbols 2"];

thread_local! {
    static SYSTEM: RefCell<TextSystem> = RefCell::new(TextSystem {
        fonts: font_context(),
        layouts: LayoutContext::new(),
        ui_family: String::new(),
        ratios: HashMap::new(),
        cache: HashMap::new(),
        frame: 0,
    });
}

pub(crate) fn with_system<R>(f: impl FnOnce(&mut TextSystem) -> R) -> R {
    SYSTEM.with(|s| f(&mut s.borrow_mut()))
}

/// Registers a font file that is part of the program.
pub fn register_font(data: &'static [u8]) {
    with_system(|s| {
        s.fonts.collection.register_fonts(fontique::Blob::new(Arc::new(data)), None);
        s.ratios.clear();
        s.cache.clear();
    });
}

/// The family [`Family::Ui`] stands for.
pub fn set_ui_family(name: &str) {
    with_system(|s| {
        if s.ui_family != name {
            s.ui_family = name.to_owned();
            s.ratios.clear();
            s.cache.clear();
        }
    });
}

const FALLBACK: [GenericFamily; 2] = [GenericFamily::SystemUi, GenericFamily::SansSerif];

impl TextSystem {
    fn families(&self, family: Family) -> Vec<FontFamilyName<'static>> {
        let first = match family {
            Family::Ui if self.ui_family.is_empty() => None,
            Family::Ui => Some(FontFamilyName::Named(Cow::Owned(self.ui_family.clone()))),
            Family::Named(n) => Some(FontFamilyName::named(n)),
            Family::Monospace => Some(FontFamilyName::Generic(GenericFamily::Monospace)),
        };
        first.into_iter().chain(FALLBACK.map(FontFamilyName::Generic)).chain(SYMBOLS.map(FontFamilyName::named)).collect()
    }

    /// Line height / font size of the first font of a style. Fallback fonts do not change it, so
    /// rows keep their height whatever script a title is in.
    fn line_ratio(&mut self, style: &TextStyle) -> Option<f32> {
        if let Some(r) = self.ratios.get(&(style.family, style.weight)) {
            return *r;
        }
        let mut found = None;
        {
            let mut query = self.fonts.collection.query(&mut self.fonts.source_cache);
            let named;
            let first = match style.family {
                Family::Ui => {
                    named = self.ui_family.clone();
                    fontique::QueryFamily::Named(&named)
                }
                Family::Named(n) => fontique::QueryFamily::Named(n),
                Family::Monospace => fontique::QueryFamily::Generic(GenericFamily::Monospace),
            };
            query.set_families(std::iter::once(first).chain(FALLBACK.map(fontique::QueryFamily::Generic)));
            query.set_attributes(fontique::Attributes {
                weight: fontique::FontWeight::new(style.weight as f32),
                ..Default::default()
            });
            query.matches_with(|f| {
                found = Some(f.clone());
                fontique::QueryStatus::Stop
            });
        }
        let ratio = found.and_then(|f| {
            let face = FontRef::from_index(f.blob.data(), f.index).ok()?;
            let location = face.axes().location(f.synthesis.variation_settings());
            let m = face.metrics(Size::unscaled(), &location);
            let upem = m.units_per_em as f32;
            (upem > 0.0).then_some((m.ascent - m.descent + m.leading) / upem)
        });
        self.ratios.insert((style.family, style.weight), ratio);
        ratio
    }

    /// The style properties shared by layouts and text fields.
    pub fn properties(&mut self, style: &TextStyle) -> Vec<StyleProperty<'static, ()>> {
        let mut p = vec![
            StyleProperty::FontFamily(FontFamily::List(Cow::Owned(self.families(style.family)))),
            StyleProperty::FontSize(style.size),
            StyleProperty::FontWeight(FontWeight::new(style.weight as f32)),
            StyleProperty::LetterSpacing(style.spacing),
        ];
        if let Some(r) = self.line_ratio(style) {
            p.push(StyleProperty::LineHeight(LineHeight::FontSizeRelative(r)));
        }
        p
    }

    fn shape(&mut self, text: &str, style: &TextStyle, wrap: bool, scale: f32) -> Layout<()> {
        let props = self.properties(style);
        let mut b = self.layouts.ranged_builder(&mut self.fonts, text, scale, false);
        for p in props {
            b.push_default(p);
        }
        if wrap {
            b.push_default(StyleProperty::OverflowWrap(OverflowWrap::Anywhere));
        } else {
            b.push_default(StyleProperty::TextWrapMode(TextWrapMode::NoWrap));
        }
        b.build(text)
    }

    fn layout(&mut self, text: &SharedString, style: &TextStyle, wrap: Wrap, scale: f32) -> TextLayout {
        let words = matches!(wrap, Wrap::Words(..));
        let mut l = self.shape(text, style, words, scale);
        let mut shown = text.clone();
        let mut elided = false;
        match wrap {
            Wrap::Words(w, align) => {
                l.break_all_lines(Some(w * scale));
                let align = match align {
                    Align::Left => Alignment::Left,
                    Align::Center => Alignment::Center,
                    Align::Right => Alignment::Right,
                };
                l.align(align, AlignmentOptions::default());
            }
            Wrap::None => l.break_all_lines(None),
            Wrap::Elide(w) => {
                l.break_all_lines(None);
                // Half a pixel of slack: a box sized from this very text must not elide it.
                let max = w * scale + 0.5;
                if l.width() > max {
                    elided = true;
                    let mut dots = self.shape("…", style, false, scale);
                    dots.break_all_lines(None);
                    let mut cut = elide_at(&l, max - dots.width());
                    loop {
                        shown = format!("{}…", &text[..cut]).into();
                        l = self.shape(&shown, style, false, scale);
                        l.break_all_lines(None);
                        // Kerning or joining with the dots can still be a little wider.
                        if l.width() <= max || cut == 0 {
                            break;
                        }
                        cut = text[..cut].char_indices().next_back().map_or(0, |(i, _)| i);
                    }
                }
            }
        }
        TextLayout {
            width: l.full_width() / scale,
            height: l.height() / scale,
            lines: l.len(),
            elided,
            text: shown,
            runs: glyph_runs(&l),
        }
    }
}

/// The byte position up to which the text (in reading order) fits into `max` physical pixels.
fn elide_at(l: &Layout<()>, max: f32) -> usize {
    let mut clusters: Vec<(usize, usize, f32)> = l
        .lines()
        .flat_map(|line| line.runs().flat_map(|r| r.clusters().map(|c| (c.text_range(), c.advance())).collect::<Vec<_>>()))
        .map(|(r, a)| (r.start, r.end, a))
        .collect();
    // Runs come in visual order; right-to-left text is cut at its logical end all the same.
    clusters.sort_unstable_by_key(|c| c.0);
    let (mut end, mut width) = (0, 0.0);
    for (_, e, a) in clusters {
        width += a;
        if width > max {
            break;
        }
        end = end.max(e);
    }
    end
}

/// The glyph boxes of a font whose glyphs are pictures in an `sbix` table (emoji on Android 17).
/// swash ignores the boxes, so its pictures sit too high without them.
fn sbix_metrics(font: &FontData, size: f32) -> Option<GlyphMetrics<'_>> {
    let font = FontRef::from_index(font.data.data(), font.index).ok()?;
    font.sbix().ok()?;
    Some(font.glyph_metrics(Size::new(size), LocationRef::default()))
}

/// Flattens a laid out text into glyph runs (positions from its top left).
pub(crate) fn glyph_runs(l: &Layout<()>) -> Vec<GlyphRun> {
    let mut out = Vec::new();
    for line in l.lines() {
        for item in line.items() {
            let PositionedLayoutItem::GlyphRun(g) = item else { continue };
            let run = g.run();
            let synthesis = run.synthesis();
            let sbix = sbix_metrics(run.font(), run.font_size());
            // A picture's place is relative to the lower left of its glyph's (empty) outline.
            let shift = |id: u32| {
                let b = sbix.as_ref().and_then(|m| m.bounds(GlyphId::new(id)));
                b.map_or((0.0, 0.0), |b| (b.x_min, -b.y_min))
            };
            out.push(GlyphRun {
                font: run.font().clone(),
                size: run.font_size(),
                coords: run.normalized_coords().iter().map(|c| c.to_bits()).collect(),
                skew: synthesis.skew(),
                embolden: synthesis.embolden(),
                glyphs: g
                    .positioned_glyphs()
                    .map(|g| {
                        let (dx, dy) = shift(g.id);
                        Glyph { id: g.id as u16, x: g.x + dx, y: g.y + dy }
                    })
                    .collect(),
            });
        }
    }
    out
}

/// The layout of `text`, shaped now or taken from the cache.
pub fn layout(text: &SharedString, style: &TextStyle, wrap: Wrap, scale: f32) -> Rc<TextLayout> {
    with_system(|s| {
        let key = Key::new(text, style, wrap, scale);
        let frame = s.frame;
        if let Some(c) = s.cache.get_mut(&key) {
            c.used = frame;
            return c.layout.clone();
        }
        let l = Rc::new(s.layout(text, style, wrap, scale));
        s.cache.insert(key, Cached { layout: l.clone(), used: frame });
        l
    })
}

/// Called once per frame: forgets layouts that have not been used for a while.
pub(crate) fn next_frame() {
    with_system(|s| {
        s.frame += 1;
        if s.frame.is_multiple_of(64) && s.cache.len() > 512 {
            let old = s.frame.saturating_sub(240);
            s.cache.retain(|_, c| c.used >= old);
        }
    });
}

/// A stable hash of a font instance, for glyph caches.
pub fn coords_hash(coords: &[i16]) -> u64 {
    let mut h = std::hash::DefaultHasher::new();
    coords.hash(&mut h);
    h.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: TextStyle = TextStyle::new(16.0, 400);

    #[test]
    fn measuring_and_eliding() {
        let long: SharedString = "A rather long song title that will not fit".into();
        let full = layout(&long, &S, Wrap::None, 2.0);
        assert!(full.width > 200.0 && !full.elided && full.lines == 1);
        let cut = layout(&long, &S, Wrap::Elide(120.0), 2.0);
        assert!(cut.elided && cut.width <= 120.5, "{}", cut.width);
        assert!(cut.text.ends_with('…') && cut.text.starts_with("A rather"));
        // A box of exactly the text's width does not elide it.
        assert!(!layout(&long, &S, Wrap::Elide(full.width), 2.0).elided);
        // Scale changes glyph positions, not logical size.
        let other = layout(&long, &S, Wrap::None, 1.0);
        assert!((other.width - full.width).abs() < 2.0);
    }

    #[test]
    fn right_to_left_elides_at_the_logical_end() {
        let t: SharedString = "مرحبا بالعالم الكبير جدا".into();
        let cut = layout(&t, &S, Wrap::Elide(70.0), 1.0);
        assert!(cut.elided && cut.width <= 70.5);
        assert!(t.starts_with(cut.text.trim_end_matches('…')) && cut.text.chars().count() > 3);
    }

    #[test]
    fn wrapping() {
        let t: SharedString = "one two three four five six seven\nnew line".into();
        let l = layout(&t, &S, Wrap::Words(90.0, Align::Center), 1.0);
        assert!(l.lines >= 4 && l.width <= 90.5);
        // A word wider than the box is broken, not cut off.
        let l = layout(&"Donaudampfschifffahrtsgesellschaft".into(), &S, Wrap::Words(60.0, Align::Left), 1.0);
        assert!(l.lines > 2 && l.width <= 60.5, "{}", l.width);
    }

    #[test]
    fn the_cache_returns_the_same_layout() {
        let t: SharedString = "cached".into();
        assert!(Rc::ptr_eq(&layout(&t, &S, Wrap::None, 1.0), &layout(&"cached".into(), &S, Wrap::None, 1.0)));
    }
}
