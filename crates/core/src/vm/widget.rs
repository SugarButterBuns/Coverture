//! The home screen widget (`WidgetComponent` / `WidgetProvider`): which layout to use for a size
//! and what it shows.

use playback::RepeatMode;

use super::playback::NowPlaying;
use crate::runtime::AppRuntime;

/// The widget layouts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum WidgetLayout {
    /// No song: `widget_default`.
    Default,
    /// 180x48: play/pause, prev/next.
    ThinStick,
    /// 304x48: all controls.
    WideStick,
    /// 180x80: cover + timeline controls.
    ThinWafer,
    /// 304x80: cover + all controls.
    WideWafer,
    /// 180x152 (also the fallback): cover + bar + timeline controls.
    ThinDocked,
    /// 304x152: cover + bar + all controls.
    WideDocked,
    /// 180x272: cover, title, artist, timeline controls.
    ThinPane,
    /// 304x272: cover, title, artist, all controls.
    WidePane,
}

/// The responsive size table (dp).
pub const LAYOUTS: [((f32, f32), WidgetLayout); 8] = [
    ((180.0, 48.0), WidgetLayout::ThinStick),
    ((304.0, 48.0), WidgetLayout::WideStick),
    ((180.0, 80.0), WidgetLayout::ThinWafer),
    ((304.0, 80.0), WidgetLayout::WideWafer),
    ((180.0, 152.0), WidgetLayout::ThinDocked),
    ((304.0, 152.0), WidgetLayout::WideDocked),
    ((180.0, 272.0), WidgetLayout::ThinPane),
    ((304.0, 272.0), WidgetLayout::WidePane),
];

/// Pick the layout for an available size (`updateAppWidgetCompat` before Android 12): the
/// largest that fits, else the smallest.
pub fn layout_for(width_dp: f32, height_dp: f32) -> WidgetLayout {
    LAYOUTS
        .iter()
        .filter(|((w, h), _)| *w <= width_dp && *h <= height_dp)
        .max_by(|a, b| (a.0.0 * a.0.1).total_cmp(&(b.0.0 * b.0.1)))
        .or_else(|| LAYOUTS.iter().min_by(|a, b| (a.0.0 * a.0.1).total_cmp(&(b.0.0 * b.0.1))))
        .map(|(_, l)| *l)
        .unwrap_or(WidgetLayout::ThinDocked)
}

impl WidgetLayout {
    /// Whether repeat / shuffle buttons are shown.
    pub fn full_controls(self) -> bool {
        matches!(self, WidgetLayout::WideStick | WidgetLayout::WideWafer | WidgetLayout::WideDocked | WidgetLayout::WidePane)
    }
    /// Whether the cover is shown (wafers only if `can_display_wafer_cover`).
    pub fn shows_cover(self, sdk: Option<u32>, round_mode: bool) -> bool {
        match self {
            WidgetLayout::ThinWafer | WidgetLayout::WideWafer => sdk.is_some_and(|s| s >= 31) || !round_mode,
            WidgetLayout::Default | WidgetLayout::ThinStick | WidgetLayout::WideStick => false,
            _ => true,
        }
    }
    /// Whether title and artist text are shown.
    pub fn shows_text(self) -> bool {
        matches!(self, WidgetLayout::ThinPane | WidgetLayout::WidePane)
    }
}

/// Everything a widget draws (`WidgetComponent.PlaybackState`).
#[derive(Clone, Debug, PartialEq)]
pub struct WidgetState {
    /// The song.
    pub song: NowPlaying,
    /// Playing.
    pub is_playing: bool,
    /// Repeat mode (icon `ic_repeat_off_24` / `ic_repeat_on_24` / `ic_repeat_one_24`).
    pub repeat_mode: RepeatMode,
    /// Shuffle (icon `ic_shuffle_on_24` / `ic_shuffle_off_24`).
    pub is_shuffled: bool,
    /// Whether rounded backgrounds are used (`roundMode || sdk >= 31`).
    pub rounded: bool,
    /// Cover corner radius rule: Android 12+ uses the system radius, else round mode uses the
    /// large shape corner, else square.
    pub cover_corner_radius: CoverCorners,
    /// Square-crop the cover.
    pub square_cover: bool,
}

/// How the widget cover is rounded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CoverCorners {
    /// `system_app_widget_inner_radius`.
    System,
    /// `m3_shape_corners_large`.
    Large,
    /// Square.
    None,
}

/// The widget state, or `None` for the default (empty) widget.
pub fn widget_state(rt: &AppRuntime) -> Option<WidgetState> {
    let pm = rt.playback();
    let song = pm.current_song()?;
    let settings = rt.settings();
    let sdk = settings.sdk();
    let s31 = sdk.is_some_and(|s| s >= 31);
    Some(WidgetState {
        song: NowPlaying::of(&song),
        is_playing: pm.progression().is_playing,
        repeat_mode: pm.repeat_mode(),
        is_shuffled: pm.is_shuffled(),
        rounded: settings.round_mode() || s31,
        cover_corner_radius: if s31 {
            CoverCorners::System
        } else if settings.round_mode() {
            CoverCorners::Large
        } else {
            CoverCorners::None
        },
        square_cover: settings.force_square_covers(),
    })
}
