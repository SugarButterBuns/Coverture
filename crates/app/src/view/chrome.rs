//! Around the content: toolbars, tabs, floating buttons, snackbar, dialog and sheet frames.

use std::rc::Rc;

use coverture_ui::{Align, Axis, Color, DragPhase, Icon, Radii, Rect, Scroll, SharedString, TextStyle};

use super::basics::{IconButton, Kind};
use super::{Cx, icons};
use crate::handle::Globals;
use crate::i18n::tr_fmt;
use crate::theme::TOOLBAR_HEIGHT;

/// What a button does.
pub type Act = fn(&Globals);

/// A toolbar: navigation icon, title, actions, overflow (three dots).
pub struct Toolbar<'a> {
    pub title: SharedString,
    pub subtitle: SharedString,
    pub nav: Option<(&'static Icon, Act)>,
    pub centered: bool,
    pub styles: (TextStyle, TextStyle),
    pub actions: &'a [(&'static Icon, Act)],
    pub overflow: Option<Act>,
    /// The actions can be used.
    pub enabled: bool,
}

impl Cx<'_, '_> {
    pub fn plain_toolbar(&self, title: SharedString) -> Toolbar<'static> {
        Toolbar {
            title,
            subtitle: SharedString::default(),
            nav: None,
            centered: false,
            styles: (self.ty.title_large_em, self.ty.label_medium_em),
            actions: &[],
            overflow: None,
            enabled: true,
        }
    }

    pub fn toolbar(&mut self, r: Rect, t: Toolbar) {
        let p = self.p;
        self.ui.push_id("toolbar");
        let start = if t.nav.is_some() { 56.0 } else { 16.0 };
        let count = t.actions.len() + usize::from(t.overflow.is_some());
        let end = 4.0 + count as f32 * 48.0;
        let y = (r.h - 48.0) / 2.0;
        if let Some((icon, f)) = t.nav {
            let at = self.at(r, 4.0, y, 48.0, 48.0);
            self.icon_button("nav", at, IconButton { fg: Some(p.on_surface), ..IconButton::new(icon) }, f);
        }
        let (at, align) = if t.centered {
            (r.center(r.w - 2.0 * f32::max(start, end), r.h), Align::Center)
        } else {
            let x = start + if t.nav.is_some() { 4.0 } else { 0.0 };
            (self.at(r, x, 0.0, r.w - start - end - 4.0, r.h), self.start())
        };
        self.lines(at, align, &[
            (&t.title, t.styles.0, p.on_surface),
            (&t.subtitle, t.styles.1, p.on_surface_variant),
        ]);
        for (i, (icon, f)) in t.actions.iter().enumerate() {
            let at = self.at(r, r.w - 4.0 - (count - i) as f32 * 48.0, y, 48.0, 48.0);
            self.icon_button(("action", i), at, IconButton { enabled: t.enabled, ..IconButton::new(icon) }, *f);
        }
        if let Some(f) = t.overflow {
            let at = self.at(r, r.w - 52.0, y, 48.0, 48.0);
            self.icon_button("overflow", at, IconButton::new(&icons::MORE_VERT_24), f);
        }
        self.ui.pop_id();
    }

    /// The toolbar while rows are selected.
    pub fn selection_toolbar(&mut self, r: Rect) {
        let count = self.g.selection.get_count();
        let t = Toolbar {
            nav: Some((&icons::CLOSE_24, |g| g.selection.invoke_clear())),
            actions: &[
                (&icons::PLAY_NEXT_24, |g| g.selection.invoke_play_next()),
                (&icons::PLAYLIST_ADD_24, |g| g.selection.invoke_add_to_playlist()),
            ],
            overflow: Some(|g| g.selection.invoke_action("menu".into())),
            ..self.plain_toolbar(tr_fmt("fmt_selected", &[&count.to_string()]))
        };
        self.toolbar(r, t);
    }

    /// The bar behind a toolbar, coloured once content scrolled below it. Returns where the
    /// toolbar goes.
    pub fn app_bar(&mut self, r: Rect, lifted: bool) -> Rect {
        let id = self.ui.id("appbar");
        let bg = if lifted { self.p.surface_container } else { self.p.surface };
        let bg = self.ui.animate_color(id, bg, self.short);
        self.ui.surface(r);
        self.ui.rect(r, 0.0, bg);
        Rect::new(r.x, r.y + self.inset.top, r.w, TOOLBAR_HEIGHT)
    }

    /// Scrollable tabs. `at` is the shown tab, between two while swiping.
    pub fn tabs(&mut self, r: Rect, labels: &[SharedString], at: f32, scroll: &Rc<Scroll>, f: fn(&Globals, i32)) {
        let p = self.p;
        self.ui.push_id("tabs");
        let style = self.ty.title_small_em;
        let widths: Vec<f32> = labels.iter().map(|l| self.ui.text_width(l, &style) + 32.0).collect();
        let total = widths.iter().sum::<f32>() + 32.0;
        let current = at.round() as usize;
        // Bring a newly chosen tab into view.
        let id = self.ui.id("current");
        let seen = self.ui.state(id, || usize::MAX);
        if seen.replace(current) != current && scroll.viewport() > 0.0 {
            let x = 16.0 + widths.iter().take(current).sum::<f32>() + widths.get(current).copied().unwrap_or(0.0) / 2.0;
            let x = if self.rtl { total.max(r.w) - x } else { x };
            scroll.animate_to(x - r.w / 2.0, std::time::Duration::from_millis(self.medium as u64));
        }
        let id = self.ui.id("scroll");
        self.ui.begin_scroll(id, r, scroll, Axis::X, total);
        let row = Rect::new(r.x, r.y, total.max(r.w), r.h);
        let mut x = 16.0;
        for (i, (label, w)) in labels.iter().zip(&widths).enumerate() {
            let id = self.ui.id(i);
            let tab = self.at(row, x, 0.0, *w, r.h);
            x += w;
            let near = 1.0 - (at - i as f32).abs().min(1.0);
            self.ink(id, tab, 0.0, p.on_surface);
            self.txt_center(tab, label, style, p.on_surface_variant.lerp(p.primary, near));
            let line = Rect::new(tab.x + 16.0, tab.bottom() - 3.0, w - 32.0, 3.0);
            self.ui.rect(line, Radii::top(3.0), p.primary.fade(near));
            self.click(id, tab, move |g| f(g, i as i32));
        }
        self.ui.end_scroll();
        self.ui.pop_id();
    }

    /// The floating action button.
    pub fn fab(&mut self, r: Rect, icon: &'static Icon, degrees: f32, f: Act) {
        let id = self.ui.id("fab");
        let p = self.p;
        self.ui.shadow(r, 16.0, 6.0, 3.0, Color::rgba(0, 0, 0, 0x40));
        self.ui.rect(r, 16.0, p.primary_container);
        self.ink(id, r, 16.0, p.on_primary_container);
        let degrees = self.anim(id.with("turn"), degrees, self.medium);
        self.ui.icon_turned(r.center(24.0, 24.0), icon, p.on_primary_container, degrees);
        self.click(id, r, f);
    }

    /// The "+" button that opens a few labelled actions above it.
    pub fn speed_dial(&mut self, r: Rect, items: &[(&'static Icon, &str, Act)]) {
        let p = self.p;
        let open = self.g.local.speed_dial_open.get();
        let id = self.ui.id("dial");
        let t = self.anim(id, if open { 1.0 } else { 0.0 }, self.medium);
        for (i, (icon, key, f)) in items.iter().enumerate() {
            if t == 0.0 {
                break;
            }
            self.ui.push_alpha(t);
            let label = self.tr(key);
            let style = self.ty.label_large_em;
            let w = self.ui.text_width(&label, &style) + 24.0;
            let y = -((items.len() - i) as f32) * 64.0 * t;
            let row = if self.rtl { Rect::new(r.x, r.y + y, w + 64.0, 56.0) } else { Rect::new(r.right() - w - 64.0, r.y + y, w + 64.0, 56.0) };
            let chip = self.at(row, 0.0, 12.0, w, 32.0);
            self.ui.shadow(chip, 8.0, 3.0, 0.0, Color::rgba(0, 0, 0, 0x30));
            self.ui.rect(chip, 8.0, p.surface_container_high);
            self.txt_center(chip, &label, style, p.on_surface);
            let small = self.at(row, w + 12.0, 4.0, 48.0, 48.0);
            self.ui.rect(small, 12.0, p.secondary_container);
            self.ui.icon(small.center(24.0, 24.0), icon, p.on_secondary_container);
            self.ui.pop_alpha();
            if open {
                let f = *f;
                self.click(id.with(i), row, move |g| {
                    g.local.speed_dial_open.set(false);
                    f(g);
                });
            }
        }
        self.fab(r, &icons::ADD_24, if open { 135.0 } else { 0.0 }, |g| {
            g.local.speed_dial_open.set(!g.local.speed_dial_open.get());
        });
    }

    /// A small menu hanging from the toolbar's end.
    pub fn popup_menu(&mut self, corner: Rect, entries: &[(&str, Act)]) {
        let p = self.p;
        let r = self.at(corner, corner.w - 208.0, 8.0, 200.0, 16.0 + entries.len() as f32 * 48.0);
        self.ui.surface(r);
        self.ui.shadow(r, 4.0, 8.0, 2.0, Color::rgba(0, 0, 0, 0x40));
        self.ui.rect(r, 4.0, p.surface_container);
        for (i, (key, f)) in entries.iter().enumerate() {
            let id = self.ui.id(("popup", i));
            let row = Rect::new(r.x, r.y + 8.0 + i as f32 * 48.0, r.w, 48.0);
            self.ink(id, row, 0.0, p.on_surface);
            self.txt(row.inset(12.0, 0.0), &self.tr(key), self.ty.body_large, p.on_surface);
            self.click(id, row, *f);
        }
    }

    pub fn card(&mut self, r: Rect, filled: bool) {
        self.ui.rect(r, 12.0, if filled { self.p.surface_container_highest } else { self.p.surface });
        if !filled {
            self.ui.border(r, 12.0, 1.0, self.p.outline_variant);
        }
    }

    /// Wrapped text from the leading edge. Returns its height.
    pub fn para(&mut self, r: Rect, text: &SharedString, style: TextStyle, color: Color) -> f32 {
        let a = self.start();
        self.ui.paragraph(r, text, &style, a, color)
    }

    /// A column of height `length` that scrolls when it is taller than `view`.
    pub fn page(&mut self, view: Rect, scroll: &Rc<Scroll>, length: f32, f: impl FnOnce(&mut Self, Rect)) {
        let id = self.ui.id("page");
        self.ui.begin_scroll(id, view, scroll, Axis::Y, length);
        f(self, Rect::new(view.x, view.y, view.w, length.max(view.h)));
        self.ui.end_scroll();
    }

    /// A Material dialog. `content` draws in a box of `length`, scrolling if there is less room
    /// (at most `limit`).
    pub fn dialog(&mut self, d: Dialog, content: impl FnOnce(&mut Self, Rect)) {
        let p = self.p;
        let w = (self.win.w - 48.0).min(560.0);
        let title_style = self.ty.headline_small;
        let title_h = self.ui.text_height(&d.title, &title_style, w - 48.0);
        let buttons = d.confirm.is_some() || d.cancel.is_some() || d.neutral.is_some();
        let frame = 24.0 + title_h + 16.0 + if buttons { 56.0 } else { 0.0 } + 20.0;
        // The keyboard takes the lower part of the window.
        let below = self.ime.max(self.inset.bottom);
        let space = self.win.h - self.inset.top - below - 48.0;
        let view_h = d.length.min(d.limit).min((space - frame).max(0.0));
        let h = frame + view_h;
        let free = self.win.h - if self.ime > 0.0 { self.ime } else { 0.0 };
        let y = ((free - h) / 2.0).max(self.inset.top + 24.0);
        let r = Rect::new((self.win.w - w) / 2.0, y, w, h);
        self.ui.surface(r);
        self.ui.shadow(r, 28.0, 12.0, 0.0, Color::rgba(0, 0, 0, 0x50));
        self.ui.rect(r, 28.0, p.surface_container_high);
        let mut left = r;
        left.cut_top(24.0);
        let at = left.cut_top(title_h).inset(24.0, 0.0);
        self.para(at, &d.title, title_style, p.on_surface);
        left.cut_top(16.0);
        let view = left.cut_top(view_h);
        let scroll = self.g.local.dialogs.scroll.clone();
        self.page(view, &scroll, d.length, content);
        if !buttons {
            return;
        }
        left.cut_top(16.0);
        let row = left.cut_top(40.0);
        let mut end = row.w - 24.0;
        for (key, b) in [("confirm", d.confirm), ("cancel", d.cancel)] {
            if let Some((text, enabled, f)) = b {
                let bw = self.button_width(&text, Kind::Text, false);
                end -= bw;
                let at = self.at(row, end, 0.0, bw, 40.0);
                self.button(key, at, &text, None, Kind::Text, enabled, None, f);
                end -= 8.0;
            }
        }
        if let Some((text, enabled, f)) = d.neutral {
            let bw = self.button_width(&text, Kind::Text, false);
            let at = self.at(row, 24.0, 0.0, bw, 40.0);
            self.button("neutral", at, &text, None, Kind::Text, enabled, None, f);
        }
    }

    /// A modal bottom sheet with its drag handle; it can be pulled down to close it. `content`
    /// draws in a box of `length` below the handle.
    pub fn bottom_sheet(&mut self, length: f32, appear: f32, content: impl FnOnce(&mut Self, Rect)) {
        let p = self.p;
        let w = self.win.w.min(640.0);
        let h = (length + 32.0).min(self.win.h * 0.9);
        let g = self.g.clone();
        g.local.dialogs.pull.step(self.ui);
        let y = self.win.h - h * appear + g.local.dialogs.pull.value.get();
        let r = Rect::new((self.win.w - w) / 2.0, y, w, h);
        self.ui.surface(r);
        let id = self.ui.id("sheet");
        self.ui
            .touch(id, r)
            .drag(Axis::Y, move |e| {
                let pull = &g.local.dialogs.pull;
                let dy = (e.pos.y - e.start.y).max(0.0);
                match e.phase {
                    DragPhase::Start | DragPhase::Move => pull.hold(dy),
                    DragPhase::End if dy > h * 0.35 || (dy > 16.0 && e.velocity.y > 500.0) => super::dialogs::dismiss(&g),
                    _ => pull.go(0.0, if g.theme.get_reduce_motion() { 0 } else { 200 }),
                }
            })
            .accept(|_, dy| dy > 0.0);
        self.ui.rect(r, Radii::top(28.0), p.surface_container_low);
        let handle = Rect::new(r.cx() - 16.0, r.y + 16.0, 32.0, 4.0);
        self.ui.rect(handle, 2.0, p.on_surface_variant.fade(0.4));
        let view = Rect::new(r.x, r.y + 32.0, r.w, h - 32.0);
        let scroll = self.g.local.dialogs.scroll.clone();
        self.page(view, &scroll, length, content);
    }
}

type Button = Option<(SharedString, bool, Box<dyn Fn(&Globals)>)>;

pub struct Dialog {
    pub title: SharedString,
    /// The height of the content, and the most of it that is shown at once.
    pub length: f32,
    pub limit: f32,
    pub confirm: Button,
    pub cancel: Button,
    pub neutral: Button,
}

impl Dialog {
    pub fn new(title: SharedString, length: f32) -> Self {
        Dialog { title, length, limit: f32::MAX, confirm: None, cancel: None, neutral: None }
    }
    pub fn confirm(mut self, text: SharedString, f: impl Fn(&Globals) + 'static) -> Self {
        self.confirm = Some((text, true, Box::new(f)));
        self
    }
    pub fn cancel(mut self, text: SharedString, f: impl Fn(&Globals) + 'static) -> Self {
        self.cancel = Some((text, true, Box::new(f)));
        self
    }
}

