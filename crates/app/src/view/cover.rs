//! Cover images: rounded shape, placeholder icon, playing indicator, selection badge.

use coverture_ui::scene::{Paint, PathData};
use coverture_ui::{Icon, Id, Image, Rect, SharedString, TextStyle};

use super::{Cx, icons, shapes};
use crate::contract::MusicType;

/// Bar heights of the playing indicator in each of its 30 frames, on a 24-unit grid.
const BARS: [[u8; 30]; 3] = [
    [8, 9, 10, 11, 9, 10, 11, 12, 13, 14, 15, 15, 16, 16, 16, 15, 15, 15, 11, 7, 5, 3, 3, 2, 2, 3, 3, 4, 6, 7],
    [16, 16, 15, 15, 13, 11, 9, 7, 4, 3, 2, 2, 3, 3, 3, 5, 6, 6, 10, 10, 11, 10, 11, 11, 11, 12, 13, 14, 15, 15],
    [11, 9, 6, 4, 3, 2, 2, 2, 3, 3, 5, 6, 8, 9, 10, 10, 11, 11, 10, 11, 12, 13, 14, 15, 15, 16, 16, 15, 15, 14],
];

pub struct Cover<'a> {
    pub image: &'a Image,
    pub kind: MusicType,
    pub circular: bool,
    pub corner: f32,
    pub icon_size: f32,
    /// The current song or its parent: shows the playing indicator instead.
    pub active: bool,
    pub selected: bool,
    /// Shown instead of the image (track numbers).
    pub text: SharedString,
}

impl<'a> Cover<'a> {
    pub fn new(image: &'a Image, kind: MusicType, corner: f32, icon_size: f32) -> Self {
        Cover { image, kind, circular: false, corner, icon_size, active: false, selected: false, text: SharedString::default() }
    }
}

pub fn type_icon(t: MusicType) -> &'static Icon {
    match t {
        MusicType::Song => &icons::SONG_24,
        MusicType::Album => &icons::ALBUM_24,
        MusicType::Artist => &icons::ARTIST_24,
        MusicType::Genre => &icons::GENRE_24,
        MusicType::Playlist => &icons::PLAYLIST_24,
    }
}

impl Cx<'_, '_> {
    pub fn cover(&mut self, id: Id, r: Rect, c: Cover) {
        let p = self.p;
        let radius = if c.circular && self.round { r.w / 2.0 } else { c.corner };
        let icon = r.center(c.icon_size, c.icon_size);
        if c.active {
            self.ui.rect(r, radius, p.primary_container);
            if self.playing {
                if self.ui.is_visible(r) {
                    let frame = (self.play_clock() / 30.0) as usize % 30;
                    let u = icon.w / 24.0;
                    for (i, bar) in BARS.iter().enumerate() {
                        let h = bar[frame] as f32 * u;
                        let x = icon.x + (4 + 6 * i) as f32 * u;
                        self.ui.rect(Rect::new(x, icon.y + 20.0 * u - h, 4.0 * u, h), 0.0, p.on_primary_container);
                    }
                }
            } else {
                self.ui.icon(icon, &icons::PAUSED_INDICATOR_24, p.on_primary_container);
            }
        } else if !c.text.is_empty() {
            self.ui.rect(r, radius, p.surface_container);
            self.txt_center(r, &c.text, TextStyle::new(22.0, 400), p.on_surface);
        } else if c.image.is_empty() {
            self.ui.rect(r, radius, p.surface_container);
            self.ui.icon(icon, type_icon(c.kind), p.on_surface);
        } else {
            if c.image.data().is_some_and(|d| !d.opaque) {
                self.ui.rect(r, radius, p.surface_container);
            }
            self.ui.image(r, c.image, radius);
        }
        // Selection badge: a check in the lower trailing corner.
        let a = self.anim(id.with("badge"), if c.selected { 1.0 } else { 0.0 }, self.short);
        if a > 0.0 {
            let b = self.at(r, r.w - 24.0, r.h - 24.0, 20.0, 20.0);
            self.ui.push_alpha(a);
            self.ui.rect(b, 10.0, p.primary);
            self.ui.icon(b.center(16.0, 16.0), &icons::CHECK_20, p.on_primary);
            self.ui.pop_alpha();
        }
    }

    /// The 6-sided cookie with an icon, for empty lists.
    pub fn cookie(&mut self, r: Rect, icon: &'static Icon) {
        let r = r.center(96.0, 96.0);
        self.ui.path(r, 100.0, PathData::Static(shapes::COOKIE_6), Paint::Fill, self.p.surface_variant, 0.0);
        self.ui.icon(r.center(48.0, 48.0), icon, self.p.on_surface_variant);
    }
}
