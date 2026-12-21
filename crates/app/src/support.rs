//! UI-side helpers shared by the real app, the desktop mock and the screenshot harness:
//! theming (palettes, accents, dark/black mode, dynamic colour), locale selection for the
//! bundled translations, RGBA -> `slint::Image` conversion and small formatting helpers.

use slint::{Color, ComponentHandle, Global, Image, Rgba8Pixel, SharedPixelBuffer};

use crate::generated::palettes::{Scheme, ACCENTS};
use crate::generated::string_keys::LANGUAGES;
use crate::ui::DynamicColors;
use crate::{AccentChoice, Palette, Theme, Type};

/// Index of the "dynamic" (Material You) accent in [`ACCENTS`].
pub const DYNAMIC_ACCENT: usize = 16;
/// Default accent (Accent.kt: blue on API < 31).
pub const DEFAULT_ACCENT: usize = 5;

fn c(argb: u32) -> Color {
    Color::from_argb_encoded(argb)
}

/// Converts a generated Material scheme into the Slint `Palette` struct.
pub fn palette_from_scheme(s: &Scheme) -> Palette {
    Palette {
        primary: c(s.primary),
        on_primary: c(s.on_primary),
        primary_container: c(s.primary_container),
        on_primary_container: c(s.on_primary_container),
        secondary: c(s.secondary),
        on_secondary: c(s.on_secondary),
        secondary_container: c(s.secondary_container),
        on_secondary_container: c(s.on_secondary_container),
        tertiary: c(s.tertiary),
        on_tertiary: c(s.on_tertiary),
        tertiary_container: c(s.tertiary_container),
        on_tertiary_container: c(s.on_tertiary_container),
        error: c(s.error),
        on_error: c(s.on_error),
        error_container: c(s.error_container),
        on_error_container: c(s.on_error_container),
        surface: c(s.surface),
        on_surface: c(s.on_surface),
        surface_variant: c(s.surface_variant),
        on_surface_variant: c(s.on_surface_variant),
        outline: c(s.outline),
        outline_variant: c(s.outline_variant),
        inverse_surface: c(s.inverse_surface),
        inverse_on_surface: c(s.inverse_on_surface),
        inverse_primary: c(s.inverse_primary),
        surface_dim: c(s.surface_dim),
        surface_bright: c(s.surface_bright),
        surface_container_lowest: c(s.surface_container_lowest),
        surface_container_low: c(s.surface_container_low),
        surface_container: c(s.surface_container),
        surface_container_high: c(s.surface_container_high),
        surface_container_highest: c(s.surface_container_highest),
    }
}

/// Theme setting (set_key_theme): the UI uses 0 = auto, 1 = light, 2 = dark; the original
/// stores -1 / 1 / 2 (AppCompatDelegate night modes).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ThemeMode {
    #[default]
    Auto,
    Light,
    Dark,
}

impl ThemeMode {
    pub fn from_ui_index(i: i32) -> Self {
        match i {
            1 => Self::Light,
            2 => Self::Dark,
            _ => Self::Auto,
        }
    }
    pub fn ui_index(self) -> i32 {
        match self {
            Self::Auto => 0,
            Self::Light => 1,
            Self::Dark => 2,
        }
    }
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

/// Applies a theme to any window (each Slint window has its own copy of the globals).
pub fn apply_theme<C>(component: &C, cfg: &ThemeConfig)
where
    C: ComponentHandle,
    for<'a> Theme<'a>: Global<'a, C>,
{
    let theme = component.global::<Theme>();
    theme.set_palette(palette_from_scheme(&cfg.scheme()));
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
                primary: c(scheme.primary),
                dynamic: i == DYNAMIC_ACCENT,
            }
        })
        .collect()
}

/// Sets the safe-area insets (logical pixels).
pub fn apply_insets<C>(component: &C, top: f32, bottom: f32, left: f32, right: f32, ime: f32)
where
    C: ComponentHandle,
    for<'a> Theme<'a>: Global<'a, C>,
{
    let t = component.global::<Theme>();
    t.set_inset_top(top);
    t.set_inset_bottom(bottom);
    t.set_inset_left(left);
    t.set_inset_right(right);
    t.set_ime_bottom(ime);
}

/// The text sizes, in sp, that the text styles use.
pub const TEXT_SIZES_SP: [f32; 9] = [11.0, 12.0, 14.0, 16.0, 22.0, 24.0, 28.0, 32.0, 57.0];

/// Applies the system font size: `px[i]` is the logical size of `TEXT_SIZES_SP[i]` (Android:
/// `TypedValue.applyDimension(SP)` / density, which scales large text less since Android 14).
pub fn apply_text_sizes<C>(component: &C, px: [f32; 9])
where
    C: ComponentHandle,
    for<'a> Type<'a>: Global<'a, C>,
{
    let t = component.global::<Type>();
    let [s11, s12, s14, s16, s22, s24, s28, s32, s57] = px;
    t.set_s11(s11);
    t.set_s12(s12);
    t.set_s14(s14);
    t.set_s16(s16);
    t.set_s22(s22);
    t.set_s24(s24);
    t.set_s28(s28);
    t.set_s32(s32);
    t.set_s57(s57);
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

/// Selects the bundled translation for `tag` and the layout direction. Must be called after
/// the Slint platform was initialised (i.e. after the first window was created). All
/// `@tr` strings of every window re-evaluate immediately (runtime locale switching).
pub fn apply_locale<C>(component: &C, tag: &str)
where
    C: ComponentHandle,
    for<'a> Theme<'a>: Global<'a, C>,
{
    let lang = bundled_language_for(tag);
    let _ = slint::select_bundled_translation(lang);
    component.global::<Theme>().set_rtl(is_rtl(tag));
}

// ---------------------------------------------------------------------------------------------
// Images

/// Wraps a tightly packed RGBA8 buffer (e.g. a decoded cover from the core image service).
pub fn image_from_rgba(width: u32, height: u32, rgba: &[u8]) -> Image {
    assert_eq!(rgba.len(), (width * height * 4) as usize, "RGBA buffer size mismatch");
    let buffer = SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(rgba, width, height);
    Image::from_rgba8(buffer)
}

/// Same, for premultiplied-alpha buffers.
pub fn image_from_rgba_premultiplied(width: u32, height: u32, rgba: &[u8]) -> Image {
    let buffer = SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(rgba, width, height);
    Image::from_rgba8_premultiplied(buffer)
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
