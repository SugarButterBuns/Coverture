//! Search: a field in the toolbar, filter chips, grouped results.

use std::rc::Rc;

use coverture_ui::{Axis, Rect, Scroll};

use super::basics::{IconButton, OnText};
use super::list::Room;
use super::{Cx, icons};
use crate::contract::{ListId, SearchFilter};
use crate::theme::TOOLBAR_HEIGHT;

#[derive(Default)]
pub struct SearchLocal {
    scroll: Rc<Scroll>,
    chips: Rc<Scroll>,
}

const CHIPS: [(SearchFilter, &str); 5] = [
    (SearchFilter::Songs, "lbl_songs"),
    (SearchFilter::Albums, "lbl_albums"),
    (SearchFilter::Artists, "lbl_artists"),
    (SearchFilter::Genres, "lbl_genres"),
    (SearchFilter::Playlists, "lbl_playlists"),
];

impl Cx<'_, '_> {
    pub fn search(&mut self, r: Rect, bottom: f32) {
        let g = self.g.clone();
        let (s, local) = (&g.search, &g.local.search);
        let p = self.p;
        let id = self.ui.id("open");
        let fresh = self.ui.state(id, || true).replace(false) && g.nav.get_direction() > 0;
        if fresh {
            local.scroll.set(0.0);
        }
        let bar_h = self.inset.top + TOOLBAR_HEIGHT + 48.0;
        let mut view = r;
        view.cut_top(bar_h);
        // The results scroll above the keyboard.
        let room = Room { top: 0.0, bottom: bottom.max(self.ime) };
        self.music_list(view, ListId::Search, &s.get_rows(), &local.scroll, 1, false, room, |_, _| {});

        let bar = self.app_bar(Rect { h: bar_h, ..r }, local.scroll.offset() > 0.0);
        let field = self.ui.id("field");
        if g.selection.get_count() > 0 {
            self.selection_toolbar(bar);
        } else {
            let y = (bar.h - 48.0) / 2.0;
            let at = self.at(bar, 4.0, y, 48.0, 48.0);
            let back = IconButton { fg: Some(p.on_surface), ..IconButton::new(&icons::BACK_24) };
            self.icon_button("back", at, back, |g| g.nav.invoke_back());
            let query = s.get_query();
            let at = self.at(bar, 60.0, 0.0, bar.w - 64.0 - if query.is_empty() { 16.0 } else { 52.0 }, bar.h);
            if query.is_empty() {
                self.txt(at, &self.tr("lng_search_library"), self.ty.body_large, p.on_surface_variant);
            }
            let style = coverture_ui::TextStyle { spacing: 0.0, ..self.ty.body_large };
            let edited: OnText = Rc::new(|g, t| {
                g.search.set_query(t.clone());
                g.search.invoke_query_changed(t);
            });
            self.plain_field(field, at, &query, style, false, edited, Rc::new(|_, _| {}));
            if fresh {
                self.ui.focus(field);
            }
            if !query.is_empty() {
                let at = self.at(bar, bar.w - 52.0, y, 48.0, 48.0);
                self.icon_button("clear", at, IconButton::new(&icons::CLOSE_24), |g| {
                    g.search.set_query("".into());
                    g.search.invoke_query_changed("".into());
                });
            }
        }

        // One filter at a time; tapping it again shows everything.
        let labels = CHIPS.map(|(f, key)| (f, self.tr(key), s.get_filter() == f));
        let widths = labels.each_ref().map(|(_, l, on)| self.chip_width(l, *on));
        let total = widths.iter().sum::<f32>() + 32.0 + 8.0 * 4.0;
        let row = Rect::new(r.x, r.y + bar_h - 48.0, r.w, 48.0);
        let id = self.ui.id("chips");
        self.ui.begin_scroll(id, row, &local.chips, Axis::X, total);
        let line = Rect { w: total.max(r.w), ..row };
        let mut x = 16.0 + (line.w - total) / 2.0;
        for ((f, label, on), w) in labels.iter().zip(widths) {
            let at = self.at(line, x, 8.0, w, 32.0);
            x += w + 8.0;
            let to = if *on { SearchFilter::All } else { *f };
            self.chip(("chip", *f), at, label, *on, move |g| {
                g.search.set_filter(to);
                g.search.invoke_filter_changed(to);
            });
        }
        self.ui.end_scroll();
    }
}
