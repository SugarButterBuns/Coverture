//! Theme, typography and dimensions. Mirrors values/themes.xml, typography.xml, dimens.xml and
//! the accent colour schemes of the original app. Colours come from the generated accent tables
//! (`generated/palettes.rs`) or, for the dynamic accent, the platform's Material You palette.

use std::cell::RefCell;

use coverture_ui::{Color, TextStyle};

use crate::contract::globals;

macro_rules! palette {
    ($($name:ident: $default:literal,)*) => {
        /// A Material 3 colour scheme (the subset of roles the UI uses).
        #[derive(Clone, Copy, Debug, PartialEq)]
        pub struct Palette { $(pub $name: Color,)* }
        impl Default for Palette {
            fn default() -> Self { Palette { $($name: Color::from_argb(0xff00_0000 | $default),)* } }
        }
        impl Palette {
            pub fn from_scheme(s: &crate::generated::palettes::Scheme) -> Self {
                Palette { $($name: Color::from_argb(s.$name),)* }
            }
        }
    };
}
// Default: the blue light scheme.
palette! {
    primary: 0x37618E, on_primary: 0xFFFFFF, primary_container: 0xD2E4FF, on_primary_container: 0x001C37,
    secondary: 0x535F70, on_secondary: 0xFFFFFF, secondary_container: 0xD7E3F8, on_secondary_container: 0x101C2B,
    tertiary: 0x6B5778, on_tertiary: 0xFFFFFF, tertiary_container: 0xF3DAFF, on_tertiary_container: 0x251431,
    error: 0xBA1A1A, on_error: 0xFFFFFF, error_container: 0xFFDAD6, on_error_container: 0x410002,
    surface: 0xF8F9FF, on_surface: 0x191C20, surface_variant: 0xDFE2EB, on_surface_variant: 0x43474E,
    outline: 0x73777F, outline_variant: 0xC3C6CF, inverse_surface: 0x2E3135, inverse_on_surface: 0xEFF0F7,
    inverse_primary: 0xA1C9FD, surface_dim: 0xD8DAE0, surface_bright: 0xF8F9FF,
    surface_container_lowest: 0xFFFFFF, surface_container_low: 0xF2F3FA, surface_container: 0xECEEF4,
    surface_container_high: 0xE7E8EE, surface_container_highest: 0xE1E2E8,
}

/// The logical px of each sp text size the styles use: since Android 14, large text grows less
/// than small text with the system's font size setting. The host sets them; 1:1 by default.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextSizes(pub [f32; 9]);

/// The text sizes, in sp, that the text styles use.
pub const TEXT_SIZES_SP: [f32; 9] = [11.0, 12.0, 14.0, 16.0, 22.0, 24.0, 28.0, 32.0, 57.0];

impl Default for TextSizes {
    fn default() -> Self {
        TextSizes(TEXT_SIZES_SP)
    }
}

globals! {
    Theme {
        prop palette get_palette set_palette: Palette = Palette::default();
        /// True when the palette is a dark (night) scheme.
        prop dark get_dark set_dark: bool = false;
        /// "Round mode" setting: rounded covers / UI elements (set_key_round_mode).
        prop round_mode get_round_mode set_round_mode: bool = true;
        /// Right-to-left layout direction (from the platform locale).
        prop rtl get_rtl set_rtl: bool = false;
        /// Safe-area insets (system bars, display cutout) fed by the platform.
        prop inset_top get_inset_top set_inset_top: f32 = 0.0;
        prop inset_bottom get_inset_bottom set_inset_bottom: f32 = 0.0;
        prop inset_left get_inset_left set_inset_left: f32 = 0.0;
        prop inset_right get_inset_right set_inset_right: f32 = 0.0;
        /// Height of the on-screen keyboard, if shown.
        prop ime_bottom get_ime_bottom set_ime_bottom: f32 = 0.0;
        /// Disable animations (screenshots, or the system's "remove animations" setting).
        prop reduce_motion get_reduce_motion set_reduce_motion: bool = false;
        /// The window is on screen (Android: between onStart and onStop).
        prop shown get_shown set_shown: bool = true;
        /// Counts the times the window came on screen.
        prop shown_count get_shown_count set_shown_count: i32 = 0;
        prop text_sizes get_text_sizes set_text_sizes: TextSizes = TextSizes::default();
    }
}

/// typography.xml (Inter; "em" = emphasized = semibold), at the current text sizes.
#[derive(Clone, Copy)]
pub struct Type {
    pub headline_large: TextStyle,
    pub headline_medium: TextStyle,
    pub headline_small: TextStyle,
    pub headline_small_em: TextStyle,
    pub title_large: TextStyle,
    pub title_large_em: TextStyle,
    pub title_medium: TextStyle,
    pub title_medium_em: TextStyle,
    pub title_small: TextStyle,
    pub title_small_em: TextStyle,
    pub label_large: TextStyle,
    pub label_large_em: TextStyle,
    pub label_medium: TextStyle,
    pub label_medium_em: TextStyle,
    pub label_small: TextStyle,
    pub body_large: TextStyle,
    pub body_medium: TextStyle,
    pub body_small: TextStyle,
    /// The logical size of 22 sp (lock screen clock).
    pub s22: f32,
}

impl Type {
    pub fn new(sizes: &TextSizes) -> Self {
        // Spacing and line height grow with the size, as in TextView.
        let ts = |sp: f32, weight: u16, spacing: f32, line: f32| {
            let i = TEXT_SIZES_SP.iter().position(|s| *s == sp).expect("a listed size");
            let k = sizes.0[i] / sp;
            TextStyle { size: sizes.0[i], weight, spacing: spacing * k, line: line * k, family: Default::default() }
        };
        Type {
            headline_large: ts(32.0, 400, -0.498, 40.0),
            headline_medium: ts(28.0, 400, -0.422, 36.0),
            headline_small: ts(24.0, 400, -0.326, 32.0),
            headline_small_em: ts(24.0, 600, -0.398, 32.0),
            title_large: ts(22.0, 400, -0.4, 28.0),
            title_large_em: ts(22.0, 600, -0.466, 28.0),
            title_medium: ts(16.0, 400, -0.18, 24.0),
            title_medium_em: ts(16.0, 600, -0.228, 24.0),
            title_small: ts(14.0, 400, 0.0, 20.0),
            title_small_em: ts(14.0, 600, -0.042, 20.0),
            label_large: ts(14.0, 400, 0.0, 20.0),
            label_large_em: ts(14.0, 600, -0.042, 20.0),
            label_medium: ts(12.0, 400, 0.072, 16.0),
            label_medium_em: ts(12.0, 600, 0.036, 16.0),
            label_small: ts(11.0, 400, 0.116, 16.0),
            body_large: ts(16.0, 400, -0.18, 24.0),
            body_medium: ts(14.0, 400, -0.09, 20.0),
            body_small: ts(12.0, 400, 0.01, 16.0),
            s22: sizes.0[4],
        }
    }

    /// Playback bar without its progress line: 48 cover + 2*8 margin, taller when a large
    /// system font size needs it.
    pub fn bar_height(&self) -> f32 {
        (self.label_large_em.line + self.body_small.line + 16.0).max(64.0)
    }
}

/// The progress line of the playback bar.
pub const BAR_PROGRESS_HEIGHT: f32 = 4.0;
pub const TOOLBAR_HEIGHT: f32 = 64.0;
pub const TAB_HEIGHT: f32 = 48.0;
