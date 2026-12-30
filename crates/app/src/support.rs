//! UI-side helpers shared by the real app, the desktop mock and the screenshot harness:
//! theming (palettes, accents, dark/black mode, dynamic colour), locale selection for the
//! bundled translations, RGBA -> `Image` conversion and small formatting helpers.

use coverture_ui::{Color, Image};

use crate::generated::palettes::{Scheme, ACCENTS};
use crate::generated::string_keys::LANGUAGES;
use crate::theme::TextSizes;
use crate::ui::DynamicColors;
use crate::{AccentChoice, ComponentHandle, Palette, Theme};

pub use crate::theme::TEXT_SIZES_SP;

/// Index of the "dynamic" (Material You) accent in [`ACCENTS`].
pub const DYNAMIC_ACCENT: usize = 16;
/// Default accent (Accent.kt: blue on API < 31).
pub const DEFAULT_ACCENT: usize = 5;

/// Night mode (set_key_theme). The original
/// stores -1 / 1 / 2 (AppCompatDelegate night modes).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ThemeMode {
    #[default]
    Auto,
    Light,
    Dark,
}

/// Everything that decides the colours of the UI.
#[derive(Clone, Debug)]
pub struct ThemeConfig {
    pub mode: ThemeMode,
    /// Index into [`ACCENTS`] (16 = dynamic).
    pub accent: usize,
    pub black: bool,
    pub round: bool,
    /// The platform is in night mode (used by [`ThemeMode::Auto`]).
    pub system_dark: bool,
    /// Dynamic (wallpaper) light/dark schemes from the platform, if available (API 31+).
    pub dynamic: Option<DynamicColors>,
}

impl Default for ThemeConfig {
    fn default() -> Self {
        Self { mode: ThemeMode::Auto, accent: DEFAULT_ACCENT, black: false, round: true, system_dark: false, dynamic: None }
    }
}

impl ThemeConfig {
    /// The entry of the theme list: 0 auto, 1 light, 2 dark, 3 OLED (dark and black).
    pub fn choice(&self) -> i32 {
        match self.mode {
            ThemeMode::Auto => 0,
            ThemeMode::Light => 1,
            ThemeMode::Dark if self.black => 3,
            ThemeMode::Dark => 2,
        }
    }
    pub fn set_choice(&mut self, i: i32) {
        self.mode = match i {
            1 => ThemeMode::Light,
            2 | 3 => ThemeMode::Dark,
            _ => ThemeMode::Auto,
        };
        self.black = i == 3;
    }

    pub fn is_dark(&self) -> bool {
        match self.mode {
            ThemeMode::Auto => self.system_dark,
            ThemeMode::Light => false,
            ThemeMode::Dark => true,
        }
    }

    /// The resolved scheme (accent, dynamic colour, night mode and black theme applied).
    pub fn scheme(&self) -> Scheme {
        let dark = self.is_dark();
        let accent = &ACCENTS[self.accent.min(ACCENTS.len() - 1)];
        let (light, night, black) = match &self.dynamic {
            Some(d) if self.accent == DYNAMIC_ACCENT => (&d.light, &d.dark, &d.black),
            _ => (&accent.light, &accent.dark, &accent.black),
        };
        match (dark, self.black) {
            (false, _) => *light,
            (true, false) => *night,
            (true, true) => night.with_black(black),
        }
    }
}

/// Applies a theme to any window (each has its own state).
pub fn apply_theme<C: ComponentHandle>(component: &C, cfg: &ThemeConfig) {
    let theme = component.global::<Theme>();
    theme.set_palette(Palette::from_scheme(&cfg.scheme()));
    theme.set_dark(cfg.is_dark());
    theme.set_round_mode(cfg.round);
}

/// The accent picker entries (dialog_accent.xml). The dynamic accent is listed only when the
/// platform offers dynamic colour.
pub fn accent_choices(cfg: &ThemeConfig) -> Vec<AccentChoice> {
    ACCENTS
        .iter()
        .enumerate()
        .filter(|(i, _)| *i != DYNAMIC_ACCENT || cfg.dynamic.is_some())
        .map(|(i, a)| {
            let scheme = if i == DYNAMIC_ACCENT {
                cfg.dynamic.as_ref().map(|d| if cfg.is_dark() { d.dark } else { d.light }).unwrap_or(a.light)
            } else if cfg.is_dark() {
                a.dark
            } else {
                a.light
            };
            AccentChoice {
                index: i as i32,
                name_key: a.name_string.into(),
                primary: Color::from_argb(scheme.primary),
                dynamic: i == DYNAMIC_ACCENT,
            }
        })
        .collect()
}

/// Sets the safe-area insets (logical pixels).
pub fn apply_insets<C: ComponentHandle>(component: &C, top: f32, bottom: f32, left: f32, right: f32, ime: f32) {
    let t = component.global::<Theme>();
    t.set_inset_top(top);
    t.set_inset_bottom(bottom);
    t.set_inset_left(left);
    t.set_inset_right(right);
    t.set_ime_bottom(ime);
}

/// Applies the system font size: `px[i]` is the logical size of `TEXT_SIZES_SP[i]` (Android:
/// `TypedValue.applyDimension(SP)` / density, which scales large text less since Android 14).
pub fn apply_text_sizes<C: ComponentHandle>(component: &C, px: [f32; 9]) {
    component.global::<Theme>().set_text_sizes(TextSizes(px));
}

// ---------------------------------------------------------------------------------------------
// Locale

const RTL_LANGUAGES: &[&str] = &["ar", "fa", "he", "iw", "ur", "ps", "sd", "ug", "yi", "dv", "ckb", "bqi"];

/// Maps a BCP-47 / Android locale tag ("pt-BR", "zh-Hant-TW", "in-ID", "b+sr+Latn") to the
/// name of a bundled translation (as in `translations/<name>/`), or "" for the original
/// English strings.
pub fn bundled_language_for(tag: &str) -> &'static str {
    let tag = tag.trim().trim_start_matches("b+").replace(['-', '+'], "_");
    let mut parts: Vec<&str> = tag.split(['_', '.', '@']).filter(|p| !p.is_empty()).collect();
    if parts.is_empty() {
        return "";
    }
    let lang = match parts[0].to_ascii_lowercase().as_str() {
        "in" => "id".to_string(),
        "iw" => "he".to_string(),
        "nb" | "no" => "nb".to_string(),
        l => l.to_string(),
    };
    parts.remove(0);
    let script = parts.iter().find(|p| p.len() == 4).map(|s| s.to_ascii_lowercase());
    let region = parts.iter().find(|p| p.len() == 2 || p.len() == 3).map(|s| s.to_ascii_uppercase());
    let mut candidates = Vec::new();
    if let Some(r) = &region {
        candidates.push(format!("{lang}_{r}"));
    }
    if lang == "zh" {
        let traditional = script.as_deref() == Some("hant") || matches!(region.as_deref(), Some("TW" | "HK" | "MO"));
        candidates.push(if traditional { "zh_TW".into() } else { "zh_CN".into() });
    }
    if lang == "nb" {
        candidates.push("nb_NO".into());
    }
    candidates.push(lang.clone());
    for c in candidates {
        if let Some(found) = LANGUAGES.iter().find(|l| **l == c) {
            return found;
        }
    }
    ""
}

pub fn is_rtl(tag: &str) -> bool {
    let lang = tag.split(['-', '_']).next().unwrap_or("").to_ascii_lowercase();
    RTL_LANGUAGES.contains(&lang.as_str())
}

/// Selects the bundled translation for `tag` and the layout direction. Every window shows the
/// new language with its next frame.
pub fn apply_locale<C: ComponentHandle>(component: &C, tag: &str) {
    crate::i18n::set_ui_language(bundled_language_for(tag));
    component.global::<Theme>().set_rtl(is_rtl(tag));
}

// ---------------------------------------------------------------------------------------------
// Images

/// Wraps a tightly packed RGBA8 buffer (e.g. a decoded cover from the core image service).
pub fn image_from_rgba(width: u32, height: u32, rgba: &[u8]) -> Image {
    assert_eq!(rgba.len(), (width * height * 4) as usize, "RGBA buffer size mismatch");
    Image::from_rgba8(width, height, rgba)
}

/// Same, for premultiplied-alpha buffers.
pub fn image_from_rgba_premultiplied(width: u32, height: u32, rgba: &[u8]) -> Image {
    Image::from_rgba8_premultiplied(width, height, rgba)
}

// ---------------------------------------------------------------------------------------------
// Formatting

/// "3:08" / "1:02:03" from milliseconds (Long.formatDurationMs).
pub fn format_duration_ms(ms: u64) -> String {
    let secs = ms / 1000;
    let (h, m, s) = (secs / 3600, (secs / 60) % 60, secs % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

/// Deciseconds variant used by the seek bar.
pub fn format_duration_ds(ds: i64) -> String {
    format_duration_ms((ds.max(0) as u64) * 100)
}

/// "12.3 MB" style sizes (Formatter.formatFileSize).
pub fn format_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "kB", "MB", "GB", "TB"];
    let mut v = bytes as f64;
    let mut u = 0;
    while v >= 900.0 && u < UNITS.len() - 1 {
        v /= 1000.0;
        u += 1;
    }
    if u == 0 {
        format!("{bytes} B")
    } else if v < 100.0 {
        format!("{v:.2} {}", UNITS[u])
    } else {
        format!("{v:.0} {}", UNITS[u])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locale_mapping() {
        assert_eq!(bundled_language_for("pt-BR"), "pt_BR");
        assert_eq!(bundled_language_for("pt"), "pt");
        assert_eq!(bundled_language_for("de-AT"), "de");
        assert_eq!(bundled_language_for("zh-Hant-HK"), "zh_TW");
        assert_eq!(bundled_language_for("zh"), "zh_CN");
        assert_eq!(bundled_language_for("in-ID"), "id");
        assert_eq!(bundled_language_for("nb"), "nb_NO");
        assert_eq!(bundled_language_for("en-US"), "");
        assert_eq!(bundled_language_for("b+sr+Latn"), "sr");
        assert!(is_rtl("ar-SA"));
        assert!(!is_rtl("de"));
    }

    #[test]
    fn durations() {
        assert_eq!(format_duration_ms(188_000), "3:08");
        assert_eq!(format_duration_ms(3_723_000), "1:02:03");
    }
}
