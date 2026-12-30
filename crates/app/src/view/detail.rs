//! Album, artist, genre and playlist screens. Three shapes: a big header that scrolls away, a
//! low one for short windows, and two panes for wide ones.

use std::cell::Cell;
use std::hash::{DefaultHasher, Hash, Hasher};

use coverture_ui::{Color, Model, Rect, SharedString, TextStyle};

use super::basics::Kind;
use super::chrome::{Act, Toolbar};
use super::cover::Cover;
use super::list::{Ops, Reorder, Room};
use super::{Cx, Scrolls, fmt, icons};
use crate::contract::{DetailHeader, ListId, MusicType};
use crate::i18n::tr_fmt;
use crate::theme::TOOLBAR_HEIGHT;

#[derive(Default)]
pub struct DetailLocal {
    /// One position per item, so that going back finds the list as it was.
    scrolls: Scrolls,
    shown: Cell<u32>,
    reorder: Reorder,
}

const BIG_COVER: f32 = 256.0;

impl Cx<'_, '_> {
    fn header_lines(&self, h: &DetailHeader, big: bool) -> [(SharedString, TextStyle, Color); 4] {
        let (t, p) = (self.ty, self.p);
        let (name, body) = if big { (t.title_large_em, t.body_large) } else { (t.label_large_em, t.body_small) };
        [
            (self.tr(&h.type_key), t.label_medium_em, p.secondary),
            (fmt::or_key(&h.name, &h.name_key), name, p.on_surface),
            (h.subhead.clone(), body, p.on_surface_variant),
            (fmt::info(h.info, &h.date, &"".into(), h.count_a, h.count_b, &h.extra), body, p.on_surface_variant),
        ]
    }
    fn header_height(&self, h: &DetailHeader) -> f32 {
        self.header_lines(h, true).iter().filter(|l| !l.0.is_empty()).map(|l| self.line_h(&l.1)).sum()
    }
    /// Type, name, artists (which lead to the artist) and counts, from the top of `r`.
    fn header_texts(&mut self, mut r: Rect, h: &DetailHeader, big: bool) {
        for (i, (text, style, color)) in self.header_lines(h, big).iter().enumerate() {
            if text.is_empty() {
                continue;
            }
            let line = r.cut_top(self.line_h(style));
            let a = self.start();
            self.ui.text(line, text, style, a, *color);
            if i == 2 && h.r#type == MusicType::Album {
                let id = self.ui.id("subhead");
                self.click(id, line, |g| g.detail.invoke_subhead_clicked());
            }
        }
    }
    fn header_cover(&mut self, r: Rect, h: &DetailHeader, icon: f32) {
        let id = self.ui.id("cover");
        let mut c = Cover::new(&h.cover, h.r#type, self.corner(28.0), icon);
        c.circular = h.r#type == MusicType::Artist;
        self.cover(id, r, c);
    }
    fn play_buttons(&mut self, r: Rect, enabled: bool) {
        let w = (r.w - 8.0) / 2.0;
        let (play, shuffle) = (self.tr("lbl_play"), self.tr("lbl_shuffle"));
        let at = self.at(r, 0.0, 0.0, w, 40.0);
        self.button("play", at, &play, Some(&icons::PLAY_24), Kind::Tonal, enabled, None, |g| g.detail.invoke_play());
        let at = self.at(r, w + 8.0, 0.0, w, 40.0);
        self.button("shuffle", at, &shuffle, Some(&icons::SHUFFLE_OFF_24), Kind::Filled, enabled, None, |g| {
            g.detail.invoke_shuffle()
        });
    }

    pub fn detail(&mut self, r: Rect, bottom: f32) {
        let g = self.g.clone();
        let (s, local) = (&g.detail, &g.local.detail);
        let h = s.get_header();
        let editing = s.get_editing();
        let mut key = DefaultHasher::new();
        (h.r#type, &h.name, &h.name_key, &h.date, &h.subhead).hash(&mut key);
        let key = key.finish() as u32;
        let scroll = local.scrolls.get(key);
        if local.shown.replace(key) != key && g.nav.get_direction() > 0 {
            scroll.set(0.0);
        }

        let two_pane = r.w >= 600.0;
        let big = !two_pane && r.h >= 480.0;
        let bar_h = self.inset.top + TOOLBAR_HEIGHT;
        let texts_h = self.header_height(&h);
        let header_h = if two_pane {
            0.0
        } else if big {
            16.0 + BIG_COVER + 16.0 + texts_h + 12.0 + 40.0 + 12.0
        } else {
            16.0 + 80.0 + 16.0
        };
        let mut view = r;
        view.cut_top(bar_h);
        if two_pane {
            view.cut_top(1.0);
            let pane = self.at(view, 0.0, 0.0, r.w * 0.4, view.h);
            let mut col = pane.inset(16.0, 16.0);
            let row = col.cut_top(192.0);
            let at = self.at(row, 0.0, 0.0, 192.0, 192.0);
            self.header_cover(at, &h, 64.0);
            col.cut_top(16.0);
            self.header_texts(col.cut_top(texts_h), &h, true);
            col.cut_top(16.0);
            self.play_buttons(col.cut_top(40.0), h.playable);
            view = self.at(view, r.w * 0.4, 0.0, r.w * 0.6, view.h);
        }
        let room = Room { top: header_h + 1.0, bottom };
        let head = |cx: &mut Self, r: Rect| {
            if two_pane {
                return;
            }
            if big {
                cx.header_cover(Rect::new(r.cx() - BIG_COVER / 2.0, r.y + 16.0, BIG_COVER, BIG_COVER), &h, 96.0);
                let mut col = r.inset(16.0, 0.0);
                col.cut_top(32.0 + BIG_COVER);
                cx.header_texts(col.cut_top(texts_h), &h, true);
                col.cut_top(12.0);
                cx.play_buttons(col.cut_top(40.0), h.playable);
            } else {
                let at = cx.at(r, 16.0, 16.0, 80.0, 80.0);
                cx.header_cover(at, &h, 40.0);
                let at = cx.at(r, 112.0, 16.0, r.w - 128.0, 80.0);
                let small: f32 =
                    cx.header_lines(&h, false).iter().filter(|l| !l.0.is_empty()).map(|l| cx.line_h(&l.1)).sum();
                cx.header_texts(at.center(at.w, small), &h, false);
            }
            cx.divider(Rect::new(r.x, r.bottom() - 1.0, r.w, 1.0));
        };
        let rows = s.get_rows();
        if editing {
            let ops = Ops {
                state: |g| &g.local.detail.reorder,
                len: |g| g.detail.get_rows().row_count(),
                click: |_, _| {},
                remove: |g, i| g.detail.invoke_remove_row(i),
                shift: |g, from, to| g.detail.invoke_move_row(from, to),
            };
            self.reorder_list(view, &rows, &scroll, ops, room, head, |_, _| {});
        } else {
            self.music_list(view, ListId::Detail, &rows, &scroll, 1, true, room, head);
        }

        // ---- the toolbar: the name moves into it once it scrolled away
        let collapsed = two_pane || scroll.offset() > header_h - 48.0;
        let bar = self.app_bar(Rect { h: bar_h, ..r }, collapsed);
        if editing {
            self.toolbar(bar, Toolbar {
                nav: Some((&icons::CLOSE_24, |g| g.detail.invoke_cancel_edit())),
                actions: &[(&icons::SAVE_24, |g| g.detail.invoke_save_edit())],
                ..self.plain_toolbar(tr_fmt("fmt_editing", &[&h.name]))
            });
        } else if g.selection.get_count() > 0 {
            self.selection_toolbar(bar);
        } else {
            let title = if collapsed { fmt::or_key(&h.name, &h.name_key) } else { "".into() };
            let actions: &[(&'static coverture_ui::Icon, Act)] = &[
                (&icons::PLAY_24, |g| g.detail.invoke_play()),
                (&icons::SHUFFLE_OFF_24, |g| g.detail.invoke_shuffle()),
            ];
            self.toolbar(bar, Toolbar {
                nav: Some((&icons::BACK_24, |g| g.nav.invoke_back())),
                actions: if big || two_pane { &[] } else { actions },
                enabled: h.playable,
                overflow: Some(|g| g.detail.invoke_menu_action("menu".into())),
                ..self.plain_toolbar(title)
            });
        }
        if two_pane {
            self.divider(Rect::new(r.x, r.y + bar_h - 1.0, r.w, 1.0));
        }
    }
}

