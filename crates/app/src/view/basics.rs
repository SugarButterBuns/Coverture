//! Material 3 building blocks: buttons, toggles, chips, sliders, text fields, progress.

use std::cell::Cell;
use std::hash::Hash;
use std::rc::Rc;
use std::time::Duration;

use coverture_ui::scene::{Paint, PathData};
use coverture_ui::text::Wrap;
use coverture_ui::{Align, Axis, Color, DragPhase, Ease, FieldSpec, Icon, Id, Radii, Rect, SharedString, TextStyle};

use super::{Cx, icons};
use crate::handle::Globals;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Kind {
    #[default]
    Standard,
    Filled,
    Tonal,
    Outlined,
    Text,
}

/// An icon button; what is not set follows its kind.
#[derive(Clone, Copy)]
pub struct IconButton {
    pub icon: &'static Icon,
    pub kind: Kind,
    pub enabled: bool,
    /// A toggle, and whether it is on.
    pub checked: Option<bool>,
    pub icon_size: f32,
    pub w: f32,
    pub h: f32,
    pub radius: Option<f32>,
    pub fg: Option<Color>,
    pub bg: Option<Color>,
}

impl IconButton {
    pub fn new(icon: &'static Icon) -> Self {
        IconButton {
            icon,
            kind: Kind::Standard,
            enabled: true,
            checked: None,
            icon_size: 24.0,
            w: 40.0,
            h: 40.0,
            radius: None,
            fg: None,
            bg: None,
        }
    }
}

impl Cx<'_, '_> {
    /// Whether the window is in the OLED theme.
    pub fn oled(&self) -> bool {
        self.p.surface == Color::BLACK
    }

    /// The colour of something that lies on the background (the player, its outlined buttons):
    /// `c`, or black in the OLED theme.
    pub fn raised(&self, c: Color) -> Color {
        if self.oled() { Color::BLACK } else { c }
    }

    /// In the OLED theme the edge of a sheet needs a line: it is as black as what is behind it.
    pub fn sheet_edge(&mut self, sheet: Rect, radius: f32, alpha: f32) {
        if self.oled() && alpha > 0.0 {
            // The line's sides and bottom are outside the window.
            let r = Rect::new(sheet.x - 1.0, sheet.y, sheet.w + 2.0, sheet.h + 2.0);
            self.ui.border(r, Radii::top(radius), 1.0, self.p.outline_variant.fade(0.6 * alpha));
        }
    }

    /// Pressed / hover feedback (the Material ripple, simplified).
    pub fn ink(&mut self, id: Id, r: Rect, radii: impl Into<Radii>, base: Color) {
        let target = if self.ui.pressed(id) {
            0.12
        } else if self.ui.hovered(id) {
            0.08
        } else {
            0.0
        };
        let a = self.ui.animate(id.with("ink"), target, 90, Ease::Linear);
        if a > 0.0 {
            self.ui.rect(r, radii, base.fade(a));
        }
    }

    /// An icon button centred in `r`, which is also what reacts to touch.
    pub fn icon_button(&mut self, key: impl Hash, r: Rect, b: IconButton, f: impl Fn(&Globals) + 'static) {
        let id = self.ui.id(key);
        let p = self.p;
        let on = b.checked == Some(true);
        let fg = b.fg.unwrap_or(match b.kind {
            Kind::Filled => p.on_primary,
            Kind::Tonal => p.on_secondary_container,
            _ if on => p.primary,
            _ => p.on_surface_variant,
        });
        let bg = b.bg.unwrap_or(match b.kind {
            Kind::Filled => p.primary,
            Kind::Tonal => p.secondary_container,
            Kind::Outlined => self.raised(p.surface_container_low),
            _ => Color::TRANSPARENT,
        });
        let box_ = r.center(b.w, b.h);
        let radius = self.anim(id.with("radius"), b.radius.unwrap_or(b.h / 2.0), self.short);
        let bg = self.ui.animate_color(id.with("bg"), bg, self.short);
        self.ui.push_alpha(if b.enabled { 1.0 } else { 0.38 });
        self.ui.rect(box_, radius, bg);
        if b.kind == Kind::Outlined {
            self.ui.border(box_, radius, 1.0, if on { p.primary } else { p.outline });
        }
        if b.enabled {
            self.ink(id, box_, radius, fg);
        }
        self.ui.icon(box_.center(b.icon_size, b.icon_size), b.icon, fg);
        self.ui.pop_alpha();
        if b.enabled {
            self.click(id, r, f);
        } else {
            // Still there: a tap on it is not one on what is below.
            self.click(id, r, |_| {});
        }
    }

    pub fn button_width(&self, text: &SharedString, kind: Kind, icon: bool) -> f32 {
        let pad = if kind == Kind::Text { 12.0 } else { 24.0 };
        (self.ui.text_width(text, &self.ty.label_large_em) + 2.0 * pad + if icon { 28.0 } else { 0.0 }).max(48.0)
    }

    /// A text button filling `r`, with radii for its leading and trailing side.
    #[allow(clippy::too_many_arguments)]
    pub fn button(
        &mut self,
        key: impl Hash,
        r: Rect,
        text: &SharedString,
        icon: Option<&'static Icon>,
        kind: Kind,
        enabled: bool,
        radii: Option<(f32, f32)>,
        f: impl Fn(&Globals) + 'static,
    ) {
        let id = self.ui.id(key);
        let p = self.p;
        let fg = match kind {
            _ if !enabled => p.on_surface.fade(0.38),
            Kind::Filled => p.on_primary,
            Kind::Tonal => p.on_secondary_container,
            Kind::Outlined => p.on_surface_variant,
            _ => p.primary,
        };
        let bg = match kind {
            Kind::Text | Kind::Outlined => Color::TRANSPARENT,
            _ if !enabled => p.on_surface.fade(0.12),
            Kind::Filled => p.primary,
            _ => p.secondary_container,
        };
        let (a, b) = radii.unwrap_or((r.h / 2.0, r.h / 2.0));
        let radii = if self.rtl { Radii::sides(b, a) } else { Radii::sides(a, b) };
        self.ui.rect(r, radii, bg);
        if kind == Kind::Outlined {
            self.ui.border(r, radii, 1.0, p.outline_variant);
        }
        if enabled {
            self.ink(id, r, radii, fg);
        }
        let style = self.ty.label_large_em;
        let pad = if kind == Kind::Text { 12.0 } else { 24.0 };
        match icon {
            Some(i) => {
                let tw = self.ui.text_width(text, &style).min(r.w - 2.0 * pad - 28.0);
                let row = r.center(tw + 28.0, r.h);
                let at = self.at(row, 0.0, (r.h - 20.0) / 2.0, 20.0, 20.0);
                self.ui.icon(at, i, fg);
                let at = self.at(row, 28.0, 0.0, tw, r.h);
                self.txt(at, text, style, fg);
            }
            None => self.txt_center(r.inset(pad.min(r.w / 4.0), 0.0), text, style, fg),
        }
        self.click(id, r, move |g| {
            if enabled {
                f(g)
            }
        });
    }

    /// Draws a switch (52 x 32) in the middle of `r`; the row around it handles the tap.
    pub fn switch(&mut self, id: Id, r: Rect, on: bool, enabled: bool) {
        let p = self.p;
        let r = r.center(52.0, 32.0);
        self.ui.push_alpha(if enabled { 1.0 } else { 0.38 });
        let bg = self.ui.animate_color(id.with("bg"), if on { p.primary } else { p.surface_container_highest }, self.short);
        self.ui.rect(r, 16.0, bg);
        if !on {
            self.ui.border(r, 16.0, 2.0, p.outline);
        }
        let pressed = self.ui.pressed(id);
        let size = self.anim(id.with("size"), if on { 24.0 } else if pressed { 28.0 } else { 16.0 }, self.short);
        let cx = self.anim(id.with("pos"), if on != self.rtl { 36.0 } else { 16.0 }, self.short);
        let thumb = Rect::new(r.x + cx - size / 2.0, r.cy() - size / 2.0, size, size);
        self.ui.rect(thumb, size / 2.0, if on { p.on_primary } else { p.outline });
        if on {
            self.ui.icon(thumb.center(16.0, 16.0), &icons::CHECK_24, p.on_primary_container);
        }
        self.ui.pop_alpha();
    }

    /// Draws a checkbox (48 x 48 with its touch feedback).
    pub fn check_box(&mut self, id: Id, r: Rect, on: bool) {
        let p = self.p;
        let b = r.center(18.0, 18.0);
        if on {
            self.ui.rect(b, 2.0, p.primary);
            self.ui.icon(b.center(16.0, 16.0), &icons::CHECK_20, p.on_primary);
        } else {
            self.ui.border(b, 2.0, 2.0, p.on_surface_variant);
        }
        self.ink(id, r.center(40.0, 40.0), 20.0, p.on_surface);
    }

    pub fn radio(&mut self, id: Id, r: Rect, on: bool) {
        let p = self.p;
        let b = r.center(20.0, 20.0);
        self.ui.border(b, 10.0, 2.0, if on { p.primary } else { p.on_surface_variant });
        let w = self.anim(id.with("dot"), if on { 10.0 } else { 0.0 }, self.short);
        self.ui.rect(b.center(w, w), w / 2.0, p.primary);
        self.ink(id, r.center(40.0, 40.0), 20.0, p.on_surface);
    }

    pub fn divider(&mut self, r: Rect) {
        self.ui.rect(r, 0.0, self.p.outline_variant);
    }

    /// Section header text, 48 high.
    pub fn header_text(&mut self, r: Rect, text: &SharedString) {
        self.txt(r.inset(16.0, 0.0), text, self.ty.label_large_em, self.p.secondary);
    }

    pub fn chip_width(&self, text: &SharedString, on: bool) -> f32 {
        self.ui.text_width(text, &self.ty.title_small_em) + if on { 8.0 + 18.0 + 8.0 + 16.0 } else { 32.0 }
    }
    /// A filter chip.
    pub fn chip(&mut self, key: impl Hash, r: Rect, text: &SharedString, on: bool, f: impl Fn(&Globals) + 'static) {
        let id = self.ui.id(key);
        let p = self.p;
        let fg = if on { p.on_secondary_container } else { p.on_surface_variant };
        if on {
            self.ui.rect(r, 8.0, p.secondary_container);
            let at = self.at(r, 8.0, (r.h - 18.0) / 2.0, 18.0, 18.0);
            self.ui.icon(at, &icons::CHECK_24, fg);
        } else {
            self.ui.border(r, 8.0, 1.0, p.outline_variant);
        }
        let x = if on { 34.0 } else { 16.0 };
        let at = self.at(r, x, 0.0, r.w - x - 16.0, r.h);
        self.txt(at, text, self.ty.title_small_em, fg);
        self.ink(id, r, 8.0, p.on_surface);
        self.click(id, r, f);
    }

    /// Connected single-choice buttons. `f` gets the chosen index, or -1 when `required` is off
    /// and the chosen one is tapped again.
    pub fn button_group(
        &mut self,
        key: impl Hash,
        r: Rect,
        options: &[SharedString],
        selected: i32,
        required: bool,
        f: impl Fn(&Globals, i32) + 'static,
    ) {
        let f = Rc::new(f);
        let group = self.ui.id(key);
        let p = self.p;
        let n = options.len();
        let w = (r.w - 2.0 * (n as f32 - 1.0)) / n as f32;
        for (i, label) in options.iter().enumerate() {
            let id = group.with(i);
            let on = i as i32 == selected;
            let b = self.at(r, i as f32 * (w + 2.0), 0.0, w, r.h);
            let side = |edge: bool| if edge || on { 20.0 } else { 8.0 };
            let a = self.anim(id.with("a"), side(i == 0), self.short);
            let z = self.anim(id.with("z"), side(i == n - 1), self.short);
            let radii = if self.rtl { Radii::sides(z, a) } else { Radii::sides(a, z) };
            self.ui.rect(b, radii, if on { p.secondary_container } else { p.surface_container });
            let fg = if on { p.on_secondary_container } else { p.on_surface_variant };
            let style = self.ty.label_large_em;
            let icon_w = if on { 28.0 } else { 0.0 };
            let tw = self.ui.text_width(label, &style).min(b.w - icon_w - 8.0);
            let row = b.center(tw + icon_w, b.h);
            if on {
                let at = self.at(row, 0.0, (b.h - 20.0) / 2.0, 20.0, 20.0);
                self.ui.icon(at, &icons::CHECK_24, fg);
            }
            let at = self.at(row, icon_w, 0.0, tw, b.h);
            self.txt(at, label, style, fg);
            self.ink(id, b, radii, p.on_surface);
            let f = f.clone();
            self.click(id, b, move |g| f(g, if on && !required { -1 } else { i as i32 }));
        }
    }

    /// A slider from `min` to `max`. `f(value, released)` is called while it moves and at the end.
    pub fn slider(
        &mut self,
        key: impl Hash,
        r: Rect,
        (min, max, step): (f32, f32, f32),
        value: f32,
        f: impl Fn(&Globals, f32, bool) + 'static,
    ) {
        let id = self.ui.id(key);
        let p = self.p;
        let track = Rect::new(r.x + 8.0, r.cy() - 2.0, r.w - 16.0, 4.0);
        let frac = ((value - min) / (max - min)).clamp(0.0, 1.0);
        let thumb = track.w * frac;
        let at = self.at(track, 0.0, 0.0, (thumb - 6.0).max(0.0), 4.0);
        self.ui.rect(at, 2.0, p.primary);
        let at = self.at(track, thumb + 6.0, 0.0, (track.w - thumb - 6.0).max(0.0), 4.0);
        self.ui.rect(at, 2.0, p.secondary_container);
        let w = if self.ui.pressed(id) { 2.0 } else { 4.0 };
        let at = self.at(track, thumb - w / 2.0, -10.0, w, 24.0);
        self.ui.rect(at, 2.0, p.primary);
        let (track, rtl) = (self.ui.to_window(track), self.rtl);
        let g = self.g.clone();
        // Where it was, for a drag that turns out to be the page scrolling.
        let before = Rc::new(Cell::new(value));
        let start = self.ui.state(id.with("start"), || value);
        self.ui.touch(id, r).grab(Axis::X, move |e| {
            let x = (e.pos.x - track.x) / track.w;
            let v = min + if rtl { 1.0 - x } else { x }.clamp(0.0, 1.0) * (max - min);
            let v = if step > 0.0 { (v / step).round() * step } else { v };
            match e.phase {
                DragPhase::Start => {
                    *start.borrow_mut() = before.get();
                    f(&g, v, false)
                }
                DragPhase::Move => f(&g, v, false),
                DragPhase::End => f(&g, v, true),
                DragPhase::Cancel => f(&g, *start.borrow(), true),
            }
        });
    }

    /// An outlined text field, 56 high (+ 20 with an error below it).
    pub fn text_field(&mut self, key: impl Hash, r: Rect, spec: Field) -> Id {
        let id = self.ui.id(key);
        let p = self.p;
        let focused = self.ui.focused(id);
        let frame = Rect::new(r.x, r.y, r.w, 56.0);
        let color = if spec.error.is_some() {
            p.error
        } else if focused {
            p.primary
        } else {
            p.outline
        };
        self.ui.border(frame, 4.0, if focused { 2.0 } else { 1.0 }, color);
        if let Some(label) = &spec.label {
            let style = self.ty.body_small;
            let w = (self.ui.text_width(label, &style) + 8.0).min(frame.w - 24.0);
            let at = self.at(frame, 12.0, -8.0, w, 16.0);
            self.ui.rect(at, 0.0, p.surface_container_high);
            self.txt_center(at.inset(4.0, 0.0), label, style, if focused { p.primary } else { p.on_surface_variant });
        }
        let inner = frame.inset(16.0, 0.0);
        if spec.value.is_empty()
            && let Some(t) = &spec.placeholder
        {
            self.txt(inner, t, self.ty.body_large, p.on_surface_variant);
        }
        if let Some(e) = &spec.error {
            let h = self.line_h(&self.ty.body_small);
            self.txt(Rect::new(inner.x, r.y + 60.0, inner.w, h), e, self.ty.body_small, p.error);
        }
        let style = TextStyle { spacing: 0.0, ..self.ty.body_large };
        self.plain_field(id, inner, &spec.value, style, spec.read_only, spec.on_edit, spec.on_accept);
        id
    }

    /// The editable text alone.
    #[allow(clippy::too_many_arguments)]
    pub fn plain_field(
        &mut self,
        id: Id,
        r: Rect,
        value: &SharedString,
        style: TextStyle,
        read_only: bool,
        on_edit: OnText,
        on_accept: OnText,
    ) {
        let (g1, g2) = (self.g.clone(), self.g.clone());
        let align = self.start();
        self.ui.text_field(id, r, FieldSpec {
            value,
            style,
            color: self.p.on_surface,
            cursor: self.p.primary,
            selection: self.p.primary.fade(0.4),
            align,
            read_only,
            number: false,
            on_edit: Rc::new(move |t| on_edit(&g1, t)),
            on_accept: Rc::new(move |t| on_accept(&g2, t)),
        });
    }

    /// Circular progress, 40 x 40. `None`: spinning.
    pub fn circular_progress(&mut self, r: Rect, progress: Option<f32>) {
        let r = r.center(40.0, 40.0);
        let p = self.p;
        let tau = std::f32::consts::TAU;
        self.ui.border(Rect::new(r.x + 1.0, r.y + 1.0, 38.0, 38.0), 19.0, 4.0, p.secondary_container);
        let spin = if progress.is_none() && !self.still() {
            self.ui.keep_animating();
            // One turn in 1.33 s.
            (self.ui.now().as_secs_f64() / 1.33).fract() as f32
        } else {
            0.0
        };
        let sweep = progress.unwrap_or(0.3).clamp(0.01, 1.0);
        let arc = PathData::arc(20.0, 20.0, 17.0, spin * tau - tau / 4.0, sweep * tau);
        self.ui.path(r, 40.0, arc, Paint::Stroke { width: 4.0, round: true }, p.primary, 0.0);
    }

    pub fn linear_progress(&mut self, r: Rect, progress: f32) {
        let done = r.w * progress.clamp(0.0, 1.0);
        let at = self.at(r, 0.0, 0.0, done, r.h);
        self.ui.rect(at, 2.0, self.p.primary);
        let at = self.at(r, (done + 4.0).min(r.w), 0.0, (r.w - done - 4.0).max(0.0), r.h);
        self.ui.rect(at, 2.0, self.p.secondary_container);
    }

    /// One line that scrolls ("marquee") when it does not fit: 1.2 s at rest, then 30 px/s. While
    /// paused it rests after three passes.
    pub fn marquee(&mut self, key: impl Hash, r: Rect, text: &SharedString, style: TextStyle, align: Align, color: Color) {
        const GAP: f32 = 48.0;
        const REST: f32 = 1200.0;
        if text.is_empty() {
            return;
        }
        let id = self.ui.id(key);
        let l = self.ui.layout(text, &style, Wrap::None);
        if l.width <= r.w + 0.5 {
            return self.ui.draw_layout(r, l, align, color);
        }
        struct State {
            text: SharedString,
            /// Milliseconds into the pass, and when that was.
            ms: f32,
            last: Duration,
            passes: u32,
            /// Pausing, resuming or coming back on screen allows new passes.
            grant: (bool, i32),
        }
        let now = self.ui.now();
        let grant = (self.playing, self.g.theme.get_shown_count());
        let s = self.ui.state(id, || State { text: text.clone(), ms: 0.0, last: now, passes: 0, grant });
        let mut s = s.borrow_mut();
        if s.text != *text {
            (s.text, s.ms, s.passes) = (text.clone(), 0.0, 0);
        }
        if s.grant != grant {
            (s.grant, s.passes) = (grant, 0);
        }
        let span = l.width + GAP;
        if !self.still() && self.ui.is_visible(r) && (self.playing || s.passes < 3) {
            let dt = now.saturating_sub(s.last).as_secs_f32() * 1000.0;
            // Time asleep in the rest counts; time off screen does not.
            s.ms += dt.min(if s.ms < REST { REST - s.ms + 1.0 } else { 100.0 });
            if s.ms > REST + span / 30.0 * 1000.0 {
                s.ms = 0.0;
                s.passes += u32::from(!self.playing);
            }
            let rest = REST - s.ms;
            self.ui.wake_after(if rest > 0.0 { Duration::from_millis(rest as u64 + 1) } else { super::TICK });
        }
        s.last = now;
        let shift = ((s.ms - REST).max(0.0) / 1000.0 * 30.0).min(span);
        self.ui.push_clip(r, 0.0);
        self.ui.draw_layout(r.translate(-shift, 0.0), l.clone(), Align::Left, color);
        if shift > 0.0 {
            self.ui.draw_layout(r.translate(span - shift, 0.0), l, Align::Left, color);
        }
        self.ui.pop_clip();
    }
}

/// Gets the text of a field.
pub type OnText = Rc<dyn Fn(&Globals, SharedString)>;

/// What an outlined text field shows and reports.
pub struct Field {
    pub value: SharedString,
    pub label: Option<SharedString>,
    pub placeholder: Option<SharedString>,
    pub error: Option<SharedString>,
    pub read_only: bool,
    pub on_edit: OnText,
    pub on_accept: OnText,
}
