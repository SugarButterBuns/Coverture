//! The player: seek bar, controls, cover swiper, the bar and the full panel.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use coverture_ui::scene::{Paint, PathData, PathOp};
use coverture_ui::{Align, Axis, Color, DragPhase, Ease, Icon, Image, Rect, SharedString};

use super::basics::{IconButton, Kind};
use super::chrome::{Act, Toolbar};
use super::cover::Cover;
use super::{Cx, Glide, icons};
use crate::contract::{BarAction, MusicType, RepeatMode};
use crate::handle::Globals;
use crate::i18n::plural;
use crate::theme::{BAR_PROGRESS_HEIGHT, TOOLBAR_HEIGHT};

pub const SEEK_BAR: f32 = 64.0;
const CONTROLS: f32 = 96.0;

/// The wave of the seek bar between `from` and `to` (px along it), moved by `phase`: half waves
/// of 20 px, 3 px high. Every piece is one exact quadratic curve, so its ends are exact too.
fn wave(from: f32, to: f32, phase: f32, amp: f32) -> PathData {
    let height = |x: f32| {
        let h = (x / 20.0).rem_euclid(1.0);
        let sign = if x.rem_euclid(40.0) < 20.0 { -12.0 } else { 12.0 };
        (sign * h * (1.0 - h), sign * (1.0 - 2.0 * h) / 20.0)
    };
    let mut ops = vec![PathOp::Move(from, height(from + phase).0 * amp)];
    let mut x = from;
    while x < to - 0.01 {
        let crossing = (((x + phase) / 20.0 + 0.001).floor() + 1.0) * 20.0 - phase;
        let next = crossing.min(to);
        // The slope just after `x`: at a crossing it belongs to the piece that starts there.
        let (_, slope) = height(x + phase + 0.001);
        let half = (next - x) / 2.0;
        let y = height(x + phase).0;
        let end = if crossing <= to { 0.0 } else { height(next + phase).0 };
        ops.push(PathOp::Quad(x + half, (y + slope * half) * amp, next, end * amp));
        x = next;
    }
    PathData::Owned(Rc::new(ops))
}

impl Cx<'_, '_> {
    fn seek_frac(&self) -> f32 {
        let s = &self.g.playback;
        let length = s.get_duration_ds();
        if length > 0 { (s.get_position_ds() as f32 / length as f32).clamp(0.0, 1.0) } else { 0.0 }
    }

    /// The wavy seek bar with position and duration, [`SEEK_BAR`] high. Always left to right.
    pub fn seek_bar(&mut self, r: Rect) {
        let p = self.p;
        let g = self.g.clone();
        let s = &g.playback;
        let id = self.ui.id("seek");
        let held = self.ui.state(id, || None::<f32>);
        let drag = *held.borrow();
        let frac = drag.unwrap_or_else(|| self.seek_frac());
        // The track's rounded ends reach 2 px past its first and last position.
        let track = Rect::new(r.x + 14.0, r.y + 24.0, r.w - 28.0, 0.0);
        let thumb = track.x + track.w * frac;
        let end = thumb - 8.0;
        let near = if self.playing { (frac / 0.03).min(1.0) } else { 0.0 };
        let amp = self.ui.animate(id.with("amp"), near, self.medium, Ease::Out);
        if end > track.x {
            let phase = if amp > 0.0 { (self.play_clock() * 0.02 % 40.0) as f32 } else { 0.0 };
            let line = if amp > 0.0 {
                wave(0.0, end - track.x, phase, amp)
            } else {
                PathData::Owned(Rc::new(vec![PathOp::Move(0.0, 0.0), PathOp::Line(end - track.x, 0.0)]))
            };
            let at = Rect::new(track.x, track.y, track.w, 8.0);
            self.ui.path(at, track.w, line, Paint::Stroke { width: 4.0, round: true }, p.primary, 0.0);
        }
        let right = track.right() + 2.0;
        let x = (thumb + 6.0).min(right);
        self.ui.rect(Rect::new(x, track.y - 2.0, right - x, 4.0), 2.0, p.secondary_container);
        let w = if drag.is_some() { 2.0 } else { 4.0 };
        self.ui.rect(Rect::new(thumb - w / 2.0, track.y - 12.0, w, 24.0), 2.0, p.primary);

        let length = s.get_duration_ds();
        let style = self.ty.body_small;
        let h = self.line_h(&style);
        let labels = Rect::new(r.x + 16.0, r.bottom() - h - 4.0, r.w - 32.0, h);
        let (text, color) = match drag {
            Some(f) => (s.invoke_format_ds((f * length as f32).round() as i32), p.primary),
            None => (s.get_position_text(), p.on_surface_variant),
        };
        self.ui.text(labels, &text, &style, Align::Left, color);
        self.ui.text(labels, &s.get_duration_text(), &style, Align::Right, p.on_surface_variant);

        if length > 0 {
            let area = Rect::new(r.x, r.y, r.w, 48.0);
            let line = self.ui.to_window(track);
            let g = self.g.clone();
            self.ui.touch(id, area).grab(Axis::X, move |e| {
                let f = ((e.pos.x - line.x) / line.w).clamp(0.0, 1.0);
                match e.phase {
                    DragPhase::Start | DragPhase::Move => *held.borrow_mut() = Some(f),
                    DragPhase::End => {
                        *held.borrow_mut() = None;
                        g.playback.invoke_seek((f * length as f32).round() as i32);
                    }
                    DragPhase::Cancel => *held.borrow_mut() = None,
                }
            });
        }
    }

    /// One of the big controls; its shape changes when it is on.
    #[allow(clippy::too_many_arguments)]
    fn control(&mut self, key: &str, r: Rect, look: Look, on: bool, icon: &'static Icon, size: f32, f: Act) {
        let p = self.p;
        let id = self.ui.id(key);
        let radius = match look {
            Look::Skip => r.w.min(r.h) / 2.0,
            _ if on => r.h * 0.29,
            _ => r.h / 2.0,
        };
        let (bg, fg) = match look {
            Look::Play if on => (p.primary, p.on_primary),
            Look::Play => (p.primary_container, p.on_primary_container),
            Look::Skip => (p.secondary_container, p.on_secondary_container),
            Look::Toggle => (self.raised(p.surface_container_low), if on { p.primary } else { p.on_surface_variant }),
        };
        let radius = self.anim(id.with("radius"), radius, self.medium);
        let bg = self.ui.animate_color(id.with("bg"), bg, self.short);
        self.ui.rect(r, radius, bg);
        if look == Look::Toggle {
            self.ui.border(r, radius, 1.0, if on { p.primary } else { p.outline });
        }
        self.ink(id, r, radius, fg);
        self.ui.icon(r.center(size, size), icon, fg);
        self.click(id, r, f);
    }

    /// Repeat, previous, play, next and shuffle, scaled to fit `r`.
    pub fn controls(&mut self, r: Rect, spacing: f32, toggles: bool) {
        let g = self.g.clone();
        let s = &g.playback;
        let natural = 64.0 * 2.0 + 96.0 + spacing * 2.0 + if toggles { 112.0 + spacing * 2.0 } else { 0.0 };
        let k = (r.w / natural).min(r.h / CONTROLS).min(1.0);
        if k <= 0.0 {
            return;
        }
        let mut x = r.x + (r.w - natural * k) / 2.0;
        let mut next = |w: f32, h: f32| {
            let at = Rect::new(x, r.cy() - h * k / 2.0, w * k, h * k);
            x += (w + spacing) * k;
            at
        };
        if toggles {
            let on = s.get_repeat() != RepeatMode::None;
            let icon = repeat_icon(s.get_repeat());
            self.control("repeat", next(56.0, 56.0), Look::Toggle, on, icon, 24.0 * k, |g| g.playback.invoke_toggle_repeat());
        }
        self.control("prev", next(64.0, 96.0), Look::Skip, false, &icons::SKIP_PREV_24, 32.0 * k, |g| g.playback.invoke_prev());
        let icon = play_icon(self.playing);
        self.control("play", next(96.0, 96.0), Look::Play, self.playing, icon, 32.0 * k, |g| g.playback.invoke_play_pause());
        self.control("next", next(64.0, 96.0), Look::Skip, false, &icons::SKIP_NEXT_24, 32.0 * k, |g| g.playback.invoke_next());
        if toggles {
            let on = s.get_shuffled();
            self.control("shuffle", next(56.0, 56.0), Look::Toggle, on, shuffle_icon(on), 24.0 * k, |g| {
                g.playback.invoke_toggle_shuffle()
            });
        }
    }

    /// What the playback bar shows: cover, title, two buttons, progress.
    pub fn playback_bar(&mut self, r: Rect) {
        let g = self.g.clone();
        let s = &g.playback;
        let p = self.p;
        self.ui.push_id("bar");
        let h = r.h - BAR_PROGRESS_HEIGHT;
        let y = (h - 48.0) / 2.0;
        let cover = s.get_cover();
        let at = self.at(r, 8.0, y, 48.0, 48.0);
        let id = self.ui.id("cover");
        self.cover(id, at, Cover::new(&cover, MusicType::Song, self.corner(12.0), 24.0));
        let at = self.at(r, 64.0, 0.0, r.w - 172.0, h);
        let (a, t) = (self.start(), self.ty);
        let (h1, h2) = (self.line_h(&t.label_large_em), self.line_h(&t.body_small));
        let mut texts = at.center(at.w, h1 + h2);
        self.marquee("title", texts.cut_top(h1), &s.get_title(), t.label_large_em, a, p.on_surface);
        self.marquee("artist", texts, &s.get_artist(), t.body_small, a, p.on_surface_variant);

        // The buttons keep their order in right-to-left languages.
        let x = if self.rtl { r.x + 4.0 } else { r.right() - 100.0 };
        let on = self.playing;
        let play = IconButton {
            radius: Some(if on { 12.0 } else { 20.0 }),
            bg: Some(if on { p.primary } else { p.primary_container }),
            fg: Some(if on { p.on_primary } else { p.on_primary_container }),
            ..IconButton::new(play_icon(on))
        };
        self.icon_button("play", Rect::new(x, r.y + y, 48.0, 48.0), play, |g| g.playback.invoke_play_pause());
        let (icon, checked): (_, Option<bool>) = match s.get_bar_action() {
            BarAction::Next => (&icons::SKIP_NEXT_24, None),
            BarAction::Repeat => (repeat_icon(s.get_repeat()), Some(s.get_repeat() != RepeatMode::None)),
            BarAction::Shuffle => (shuffle_icon(s.get_shuffled()), Some(s.get_shuffled())),
        };
        let action = IconButton {
            kind: Kind::Outlined,
            checked,
            radius: Some(if checked == Some(true) { 12.0 } else { 20.0 }),
            ..IconButton::new(icon)
        };
        self.icon_button("action", Rect::new(x + 48.0, r.y + y, 48.0, 48.0), action, |g| {
            let s = &g.playback;
            match s.get_bar_action() {
                BarAction::Next => s.invoke_next(),
                BarAction::Repeat => s.invoke_toggle_repeat(),
                BarAction::Shuffle => s.invoke_toggle_shuffle(),
            }
        });
        let frac = self.seek_frac();
        self.linear_progress(Rect::new(r.x + 8.0, r.bottom() - 4.0, r.w - 16.0, 4.0), frac);
        self.ui.pop_id();
    }

    /// The cover: swipe for the next or previous song, double tap a side to skip 10 seconds.
    pub fn cover_swiper(&mut self, r: Rect) {
        let g = self.g.clone();
        let (s, local) = (&g.playback, &g.local.swiper);
        if r.w <= 0.0 {
            return;
        }
        let corner = self.corner(28.0);
        let id = self.ui.id("swiper");
        local.drag.step(self.ui);
        local.finish(self, (s.get_cover(), s.get_title()));

        // Both pages stay where they are and are masked, as in the carousel of the original. `t`
        // is how far the left page is gone; the gap between the masks opens over the first and
        // closes over the last 18 %.
        let frac = local.drag.value.get().clamp(-1.0, 1.0);
        let t = if frac < 0.0 { -frac } else if frac > 0.0 { 1.0 - frac } else { 0.0 };
        let gap = r.w * 0.08 * (t / 0.18).min((1.0 - t) / 0.18).clamp(0.0, 1.0);
        let incoming = (r.w - gap) * ((t - 0.18) / 0.64).clamp(0.0, 1.0);
        let outgoing = r.w - gap - incoming;
        let (left, right) = match &*local.sent.borrow() {
            Some(sent) => (sent.left.clone(), sent.right.clone()),
            None if frac > 0.0 => (s.get_prev_cover(), s.get_cover()),
            None => (s.get_cover(), s.get_next_cover()),
        };
        for (i, (image, w, x)) in [(left, outgoing, r.x), (right, incoming, r.right() - incoming)].iter().enumerate() {
            if *w <= 0.0 {
                continue;
            }
            let mask = Rect::new(*x, r.y, *w, r.h);
            // The content follows the mask's centre at 20 %.
            let page = r.translate((mask.cx() - r.cx()) * 0.2, 0.0);
            if *w < r.w {
                self.ui.push_clip(mask, corner);
            }
            self.cover(id.with(i), page, Cover::new(image, MusicType::Song, corner, r.w / 4.0));
            if *w < r.w {
                self.ui.pop_clip();
            }
        }

        let g2 = self.g.clone();
        self.ui.touch(id, r).drag(Axis::X, move |e| on_swipe(&g2, r.w, e.phase, e.pos.x - e.start.x, e.velocity.x));
        for dir in [-1, 1] {
            let half = Rect::new(if dir < 0 { r.x } else { r.cx() }, r.y, r.w / 2.0, r.h);
            let f = self.on(move |g| {
                let step = &g.local.swiper.step;
                let (was, count, until) = step.get();
                let now = coverture_ui::now();
                let count = if was == dir && now < until { count + 1 } else { 1 };
                step.set((dir, count, now + Duration::from_millis(900)));
                g.playback.invoke_step(dir * 10);
            });
            self.ui.touch(id.with(("half", dir)), half).double_click(f);
        }
        let (dir, count, until) = local.step.get();
        let now = self.ui.now();
        if now < until {
            self.ui.wake_after(until - now);
            self.ui.push_clip(r, corner);
            let half = Rect::new(if dir < 0 { r.x } else { r.cx() }, r.y, r.w / 2.0, r.h);
            self.ui.push_clip(half, 0.0);
            let x = if dir < 0 { half.x - r.w * 0.3 } else { half.x };
            let blob = Rect::new(x, r.y - r.h * 0.2, r.w * 0.8, r.h * 1.4);
            self.ui.rect(blob, r.h, Color::rgba(0, 0, 0, 0x40));
            let style = self.ty.label_large_em;
            let h = self.line_h(&style);
            let mut col = half.center(half.w, 20.0 + h);
            let arrows = col.cut_top(16.0).center(48.0, 16.0);
            for i in 0..3 {
                let at = Rect::new(arrows.x + i as f32 * 16.0, arrows.y, 16.0, 16.0);
                self.ui.icon_turned(at, &icons::PLAY_SEEK_TRIANGLE, Color::WHITE, if dir < 0 { 180.0 } else { 0.0 });
            }
            col.cut_top(4.0);
            self.txt_center(col, &plural("fmt_seconds", count * 10), style, Color::WHITE);
            self.ui.pop_clip();
            self.ui.pop_clip();
        }
    }

    /// Title, artist and album as scrolling lines from the top of `r`.
    fn song_texts(&mut self, mut r: Rect, title: coverture_ui::TextStyle, body: coverture_ui::TextStyle, album: bool) {
        let g = self.g.clone();
        let s = &g.playback;
        let (a, p) = (self.start(), self.p);
        self.marquee("title", r.cut_top(title.line), &s.get_title(), title, a, p.on_surface);
        self.marquee("artist", r.cut_top(body.line), &s.get_artist(), body, a, p.on_surface_variant);
        if album {
            self.marquee("album", r.cut_top(body.line), &s.get_album(), body, a, p.on_surface_variant);
        }
    }

    /// The full player. The lowest `reserved` px are covered by the queue's handle.
    pub fn playback_panel(&mut self, r: Rect, reserved: f32) {
        let g = self.g.clone();
        let s = &g.playback;
        self.ui.push_id("panel");
        let parent = s.get_parent_name();
        let equalizer: &[(&'static Icon, Act)] = &[(&icons::CONFIG_24, |g| g.playback.invoke_open_equalizer())];
        let mut body = r;
        body.h -= reserved;
        let bar = body.cut_top(TOOLBAR_HEIGHT);
        self.toolbar(bar, Toolbar {
            subtitle: if parent.is_empty() { self.tr("lbl_all_songs") } else { parent },
            nav: Some((&icons::DOWN_24, |g| super::app::set_sheet(g, 0.0))),
            centered: true,
            styles: (self.ty.label_large_em, self.ty.body_small),
            actions: if s.get_has_equalizer() { equalizer } else { &[] },
            ..self.plain_toolbar(self.tr("lbl_playback"))
        });
        let more = IconButton::new(&icons::MORE_24);
        let menu: Act = |g| g.playback.invoke_open_menu();
        let t = self.ty;
        if r.h >= 520.0 + reserved {
            body.cut_bottom(16.0);
            let controls = body.cut_bottom(CONTROLS);
            let seek = body.cut_bottom(SEEK_BAR);
            let info = body.cut_bottom(t.title_large_em.line + 2.0 * t.body_large.line);
            let size = (body.w - 32.0).min(body.h - 32.0);
            let y = ((body.h - size) / 2.0).max(16.0);
            self.cover_swiper(Rect::new(body.cx() - size / 2.0, body.y + y, size, size));
            let at = self.at(info, 16.0, 0.0, info.w - 84.0, info.h);
            self.song_texts(at, t.title_large_em, t.body_large, true);
            let at = self.at(info, info.w - 64.0, (info.h - 48.0) / 2.0, 48.0, 48.0);
            self.icon_button("more", at, more, menu);
            self.seek_bar(seek);
            self.controls(controls.center((r.w - 32.0).min(400.0), CONTROLS), 8.0, true);
        } else if r.h >= 360.0 {
            // Low and wide: the cover beside the texts.
            body.cut_bottom(16.0);
            let h = CONTROLS * ((r.w - 24.0) / 400.0).min(1.0);
            let controls = body.cut_bottom(h);
            let seek = body.cut_bottom(68.0);
            let size = (body.h - 16.0).max(0.0);
            let at = self.at(body, 16.0, 16.0, size, size);
            self.cover_swiper(at);
            let texts = t.title_large_em.line + 2.0 * t.body_large.line;
            let at = self.at(body, size + 32.0, 16.0 + (size - texts) / 2.0, r.w - size - 104.0, texts);
            self.song_texts(at, t.title_large_em, t.body_large, true);
            let at = self.at(body, r.w - 60.0, 16.0 + (size - 48.0) / 2.0, 48.0, 48.0);
            self.icon_button("more", at, more, menu);
            self.seek_bar(Rect { h: SEEK_BAR, ..seek });
            self.controls(controls.inset(12.0, 0.0), 8.0, true);
        } else {
            let size = (body.h - 16.0).max(0.0);
            let at = self.at(body, 16.0, 8.0, size, size);
            self.cover_swiper(at);
            let texts = t.label_large_em.line + t.body_small.line;
            let buttons = CONTROLS.min(body.h - texts - 12.0).max(0.0);
            let col = self.at(body, size + 32.0, 0.0, r.w - size - 48.0, body.h);
            let mut col = col.center(col.w, texts + 4.0 + buttons);
            self.song_texts(col.cut_top(texts + 4.0), t.label_large_em, t.body_small, false);
            self.controls(col, 4.0, true);
        }
        self.ui.pop_id();
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Look {
    Toggle,
    Skip,
    Play,
}

fn play_icon(playing: bool) -> &'static Icon {
    if playing { &icons::PAUSE_24 } else { &icons::PLAY_24 }
}
fn repeat_icon(m: RepeatMode) -> &'static Icon {
    match m {
        RepeatMode::None => &icons::REPEAT_OFF_24,
        RepeatMode::All => &icons::REPEAT_ON_24,
        RepeatMode::Track => &icons::REPEAT_ONE_24,
    }
}
fn shuffle_icon(on: bool) -> &'static Icon {
    if on { &icons::SHUFFLE_ON_24 } else { &icons::SHUFFLE_OFF_24 }
}

/// A swipe that already changed the song: its two covers stay up until the animation is over
/// and the new song's cover is there.
struct Sent {
    left: Image,
    right: Image,
    before: (Image, SharedString),
    until: Duration,
}

#[derive(Default)]
pub struct SwiperLocal {
    /// Finger offset in cover widths, positive towards the previous song.
    drag: Glide,
    sent: RefCell<Option<Sent>>,
    /// Skipping by double taps: direction, count, and until when it shows.
    step: Cell<(i32, i32, Duration)>,
}

impl SwiperLocal {
    fn finish(&self, cx: &mut Cx, now_playing: (Image, SharedString)) {
        let done = match &*self.sent.borrow() {
            Some(s) => {
                let arrived = self.drag.target() == self.drag.value.get();
                let late = cx.ui.now() >= s.until;
                if arrived && !late {
                    let left = s.until - cx.ui.now();
                    cx.ui.wake_after(left);
                }
                arrived && (late || s.before.0 != now_playing.0)
            }
            None => false,
        };
        if done {
            *self.sent.borrow_mut() = None;
            self.drag.value.set(0.0);
        }
    }
}

fn on_swipe(g: &Globals, w: f32, phase: DragPhase, dx: f32, vx: f32) {
    let (s, local) = (&g.playback, &g.local.swiper);
    // No song to swipe to: nothing moves.
    let dx = if (dx > 0.0 && !s.get_has_prev()) || (dx < 0.0 && !s.get_has_next()) { 0.0 } else { dx };
    let ms = if g.theme.get_reduce_motion() { 0 } else { 260 };
    match phase {
        DragPhase::Start | DragPhase::Move => {
            *local.sent.borrow_mut() = None;
            local.drag.hold(dx / w);
        }
        DragPhase::End if dx.abs() > w * 0.5 || (dx.abs() > 16.0 && vx.abs() > 400.0 && vx * dx > 0.0) => {
            let previous = dx > 0.0;
            let (left, right) =
                if previous { (s.get_prev_cover(), s.get_cover()) } else { (s.get_cover(), s.get_next_cover()) };
            *local.sent.borrow_mut() = Some(Sent {
                left,
                right,
                before: (s.get_cover(), s.get_title()),
                until: coverture_ui::now() + Duration::from_millis(ms as u64 + 400),
            });
            local.drag.go(if previous { 1.0 } else { -1.0 }, ms);
            // Right away: the music does not wait for the animation.
            if previous { s.invoke_swipe_prev() } else { s.invoke_swipe_next() }
        }
        _ => local.drag.go(0.0, ms),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wave_pieces_join() {
        for phase in [0.0, 7.3, 20.0, 39.9] {
            let PathData::Owned(ops) = wave(0.0, 133.0, phase, 1.0) else { panic!() };
            let mut x = 0.0;
            for op in ops.iter().skip(1) {
                let PathOp::Quad(cx, cy, nx, ny) = *op else { panic!("{op:?}") };
                assert!(nx > x && nx - x <= 20.1 && cx > x && cx < nx, "{phase}: {x} {cx} {nx}");
                assert!(cy.abs() <= 6.1 && ny.abs() <= 3.1, "{phase}: {cy} {ny}");
                x = nx;
            }
            assert!((x - 133.0).abs() < 0.02);
        }
    }
}
