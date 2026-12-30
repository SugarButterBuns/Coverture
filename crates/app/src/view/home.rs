//! The home screen: one list per tab, swiped sideways.

use std::cell::Cell;
use std::rc::Rc;

use coverture_ui::{Axis, DragPhase, Model, ModelRc, Rect, Scroll};

use super::basics::Kind;
use super::chrome::Toolbar;
use super::list::Room;
use super::{Cx, Glide, Scrolls, icons};
use crate::contract::{HomeTabKind, ListId, ListRow};
use crate::handle::Globals;
use crate::theme::{TAB_HEIGHT, TOOLBAR_HEIGHT};

#[derive(Default)]
pub struct HomeLocal {
    scrolls: Scrolls,
    tabs: Rc<Scroll>,
    /// The tab in view, between two while swiping.
    pager: Glide,
    /// The tab the pager last went to, and where the finger took hold of it.
    shown: Cell<Option<i32>>,
    from: Cell<f32>,
}

pub fn tab_label(k: HomeTabKind) -> &'static str {
    match k {
        HomeTabKind::Songs => "lbl_songs",
        HomeTabKind::Albums => "lbl_albums",
        HomeTabKind::Artists => "lbl_artists",
        HomeTabKind::Genres => "lbl_genres",
        HomeTabKind::Playlists => "lbl_playlists",
    }
}

fn select(g: &Globals, tab: i32) {
    if g.home.get_current_tab() != tab {
        g.home.set_current_tab(tab);
        g.home.invoke_tab_selected(tab);
    }
}

impl Cx<'_, '_> {
    pub fn home(&mut self, r: Rect, bottom: f32, columns: usize) {
        let g = self.g.clone();
        let (s, local) = (&g.home, &g.local.home);
        let tabs: Vec<HomeTabKind> = s.get_tabs().iter().collect();
        if tabs.is_empty() {
            return;
        }
        let last = tabs.len() as i32 - 1;
        let current = s.get_current_tab().clamp(0, last);
        match local.shown.replace(Some(current)) {
            None => local.pager.value.set(current as f32),
            Some(was) if was != current => local.pager.go(current as f32, self.medium),
            _ => {}
        }
        local.pager.step(self.ui);
        let at = local.pager.value.get().clamp(0.0, last as f32);
        let bar_h = self.inset.top + TOOLBAR_HEIGHT + if last > 0 { TAB_HEIGHT } else { 0.0 };

        // ---- the pages
        let mut view = r;
        view.cut_top(bar_h);
        let id = self.ui.id("pager");
        if last > 0 {
            let g = self.g.clone();
            let w = r.w;
            let dir = if self.rtl { -1.0 } else { 1.0 };
            self.ui.touch(id, view).drag(Axis::X, move |e| {
                let local = &g.local.home;
                let moved = -(e.pos.x - e.start.x) / w * dir;
                let from = local.from.get();
                match e.phase {
                    DragPhase::Start => local.from.set(local.pager.value.get()),
                    DragPhase::Move => local.pager.hold((from + moved).clamp(0.0, last as f32)),
                    DragPhase::End | DragPhase::Cancel => {
                        let v = -e.velocity.x * dir;
                        let at = local.pager.value.get();
                        let to = if v.abs() > 400.0 {
                            if v > 0.0 { at.floor() + 1.0 } else { at.ceil() - 1.0 }
                        } else {
                            at.round()
                        };
                        let to = to.clamp(0.0, last as f32);
                        local.shown.set(Some(to as i32));
                        local.pager.go(to, if g.theme.get_reduce_motion() { 0 } else { 250 });
                        select(&g, to as i32);
                    }
                }
            });
        }
        self.ui.push_clip(view, 0.0);
        for (i, kind) in tabs.iter().enumerate() {
            let off = i as f32 - at;
            if off.abs() < 1.0 {
                let x = off * r.w * if self.rtl { -1.0 } else { 1.0 };
                self.tab_page(view.translate((x * self.ui.scale()).round() / self.ui.scale(), 0.0), *kind, bottom, columns);
            }
        }
        self.ui.pop_clip();
        self.indexing(view);

        // ---- the app bar
        let scrolled = local.scrolls.get(tabs[current as usize] as u32).offset() > 0.0;
        let bar = self.app_bar(Rect { h: bar_h, ..r }, scrolled);
        if g.selection.get_count() > 0 {
            self.selection_toolbar(bar);
        } else {
            self.toolbar(bar, Toolbar {
                actions: &[
                    (&icons::SEARCH_24, |g| g.home.invoke_search()),
                    (&icons::SORT_24, |g| g.home.invoke_sort()),
                ],
                overflow: Some(|g| g.nav.set_overflow_open(true)),
                ..self.plain_toolbar("".into())
            });
            let logo = self.at(bar, 16.0, (bar.h - 36.0) / 2.0, 36.0, 36.0);
            self.ui.icon_colored(logo, &icons::COVERTURE_LOGO);
            let at = self.at(bar, 60.0, 0.0, bar.w - 60.0 - 160.0, bar.h);
            self.txt(at, &self.tr("info_app_name"), self.ty.title_large_em, self.p.on_surface);
        }
        if last > 0 {
            let labels: Vec<_> = tabs.iter().map(|k| self.tr(tab_label(*k))).collect();
            let row = Rect::new(r.x, r.y + self.inset.top + TOOLBAR_HEIGHT, r.w, TAB_HEIGHT);
            self.tabs(row, &labels, at, &local.tabs, select);
        }
    }

    fn tab_page(&mut self, view: Rect, kind: HomeTabKind, bottom: f32, columns: usize) {
        let g = self.g.clone();
        let s = &g.home;
        let (list, rows): (ListId, ModelRc<ListRow>) = match kind {
            HomeTabKind::Songs => (ListId::HomeSongs, s.get_songs()),
            HomeTabKind::Albums => (ListId::HomeAlbums, s.get_albums()),
            HomeTabKind::Artists => (ListId::HomeArtists, s.get_artists()),
            HomeTabKind::Genres => (ListId::HomeGenres, s.get_genres()),
            HomeTabKind::Playlists => (ListId::HomePlaylists, s.get_playlists()),
        };
        let scroll = g.local.home.scrolls.get(kind as u32);
        if rows.row_count() > 0 {
            self.music_list(view, list, &rows, &scroll, columns, true, Room { top: 0.0, bottom }, |_, _| {});
            return;
        }
        scroll.set(0.0);
        if s.get_indexing().state == 1 {
            return;
        }
        // Nothing here: say so, and offer what helps.
        let (icon, text) = match kind {
            HomeTabKind::Songs => (&icons::SONG_48, "lng_empty_songs"),
            HomeTabKind::Albums => (&icons::ALBUM_48, "lng_empty_albums"),
            HomeTabKind::Artists => (&icons::ARTIST_48, "lng_empty_artists"),
            HomeTabKind::Genres => (&icons::GENRE_48, "lng_empty_genres"),
            HomeTabKind::Playlists => (&icons::PLAYLIST_48, "lng_empty_playlists"),
        };
        let new = kind == HomeTabKind::Playlists && !s.get_no_music();
        let text = self.tr(text);
        let style = self.ty.body_large;
        let h = self.ui.text_height(&text, &style, 256.0);
        let mut col = view.center(256.0, 96.0 + 8.0 + h + 8.0 + 40.0);
        self.cookie(col.cut_top(96.0), icon);
        col.cut_top(8.0);
        self.ui.paragraph(col.cut_top(h), &text, &style, coverture_ui::Align::Center, self.p.on_surface);
        col.cut_top(8.0);
        let label = self.tr(if new { "lbl_new_playlist" } else { "set_locations" });
        let w = self.button_width(&label, Kind::Filled, false);
        self.button(("empty", list), col.center(w, 40.0), &label, None, Kind::Filled, true, None, move |g| {
            if new { g.home.invoke_new_playlist() } else { g.home.invoke_set_locations() }
        });
    }

    /// The card that shows music being loaded, or that it failed.
    fn indexing(&mut self, view: Rect) {
        let info = self.g.home.get_indexing();
        if info.state == 0 {
            return;
        }
        let r = self.at(view, 16.0, 16.0, 56.0, 56.0);
        self.ui.surface(r);
        self.ui.rect(r, 16.0, self.p.surface_container_highest);
        if info.state == 1 {
            self.circular_progress(r, (info.total > 0).then_some(info.current as f32 / info.total as f32));
        } else {
            self.ui.icon(r.center(24.0, 24.0), &icons::FEATURE_REQUEST_24, self.p.error);
            let id = self.ui.id("indexing");
            self.click(id, r, |g| g.home.invoke_show_error_details());
        }
    }

    /// The toolbar's overflow menu, over everything else on the screen.
    pub fn home_overflow(&mut self, r: Rect) {
        if !self.g.nav.get_overflow_open() {
            return;
        }
        let id = self.ui.id("overflow");
        self.click(id, r, |g| g.nav.set_overflow_open(false)).opaque();
        let corner = Rect { y: r.y + self.inset.top, ..r };
        self.popup_menu(corner, &[
            ("set_root_title", |g| {
                g.nav.set_overflow_open(false);
                g.home.invoke_open_settings();
            }),
            ("lbl_about", |g| {
                g.nav.set_overflow_open(false);
                g.home.invoke_open_about();
            }),
        ]);
    }
}
