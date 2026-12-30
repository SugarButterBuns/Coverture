//! List rows.

use coverture_ui::{Axis, Color, Rect};

use super::basics::IconButton;
use super::cover::Cover;
use super::list::{Ops, Reorder};
use super::{Cx, fmt, icons};
use crate::contract::{ListId, ListRow, MusicType, RowKind};
use crate::handle::Globals;
use crate::i18n::tr_fmt;

fn clicked(g: &Globals, list: ListId, id: i32) {
    match list {
        ListId::Detail => g.detail.invoke_item_clicked(id),
        ListId::Search => g.search.invoke_item_clicked(id),
        _ => g.home.invoke_item_clicked(list, id),
    }
}
fn held(g: &Globals, list: ListId, id: i32) {
    match list {
        ListId::Detail => g.detail.invoke_item_long_pressed(id),
        ListId::Search => g.search.invoke_item_long_pressed(id),
        _ => g.home.invoke_item_long_pressed(list, id),
    }
}
fn menu(g: &Globals, list: ListId, id: i32) {
    match list {
        ListId::Detail => g.detail.invoke_item_menu(id),
        ListId::Search => g.search.invoke_item_menu(id),
        _ => g.home.invoke_item_menu(list, id),
    }
}

impl Cx<'_, '_> {
    pub fn row_height(&self, kind: RowKind) -> f32 {
        let text = self.ty.title_medium.line + self.ty.body_medium.line;
        match kind {
            RowKind::Header | RowKind::SortHeader | RowKind::EditHeader => 48.0,
            RowKind::DiscHeader => 56.0,
            RowKind::Divider => 1.0,
            // Taller when a large system font size needs it.
            RowKind::Song | RowKind::AlbumSong | RowKind::EditableSong => text.max(48.0) + 24.0,
            _ => text.max(56.0) + 24.0,
        }
    }

    /// Any row of a music list.
    pub fn music_row(&mut self, r: Rect, list: ListId, index: usize, item: &ListRow) {
        let p = self.p;
        self.ui.push_id((index, item.id));
        match item.kind {
            RowKind::Header => self.header_text(r, &fmt::title(item)),
            RowKind::SortHeader | RowKind::EditHeader => {
                let edit = item.kind == RowKind::EditHeader;
                let at = self.at(r, 16.0, 0.0, r.w - 40.0 - if edit { 96.0 } else { 48.0 }, r.h);
                self.txt(at, &fmt::title(item), self.ty.label_large_em, p.secondary);
                if edit {
                    let at = self.at(r, r.w - 108.0, 0.0, 48.0, 48.0);
                    self.icon_button("edit", at, IconButton::new(&icons::EDIT_24), |g| g.detail.invoke_header_edit());
                }
                let at = self.at(r, r.w - 60.0, 0.0, 48.0, 48.0);
                let id = item.id;
                self.icon_button("sort", at, IconButton::new(&icons::SORT_24), move |g| g.detail.invoke_header_sort(id));
            }
            RowKind::DiscHeader => {
                let at = self.at(r, 16.0, 8.0, 48.0, 40.0);
                self.ui.icon(at.center(40.0, 40.0), &icons::ALBUM_24, p.on_surface);
                let title = if item.number > 0 {
                    tr_fmt("fmt_disc_no", &[&item.number.to_string()])
                } else {
                    self.tr("def_disc")
                };
                let at = self.at(r, 80.0, 0.0, r.w - 92.0, r.h);
                let (a, t) = (self.start(), self.ty);
                self.lines(at, a, &[
                    (&title, t.label_large_em, p.on_surface),
                    (&item.extra, t.body_small, p.on_surface_variant),
                ]);
            }
            RowKind::Divider => self.divider(r),
            _ => self.item_row(r, list, item),
        }
        self.ui.pop_id();
    }

    fn item_row(&mut self, r: Rect, list: ListId, item: &ListRow) {
        let p = self.p;
        let id = self.ui.id("row");
        if item.selected {
            self.ui.rect(r, 0.0, p.primary.fade(0.12));
        }
        self.ink(id, r, 0.0, p.on_surface);
        let row = item.id;
        let hold = self.on(move |g| held(g, list, row));
        self.click(id, r, move |g| clicked(g, list, row)).long_press(hold);

        let song = matches!(item.kind, RowKind::Song | RowKind::AlbumSong);
        let size = if song { 48.0 } else { 56.0 };
        let dim = item.dimmed && !item.active;
        self.ui.push_alpha(if dim { 0.5 } else { 1.0 });
        let at = self.at(r, 16.0, 12.0, size, size);
        let mut c = Cover::new(&item.cover, item.r#type, self.corner(12.0), if song { 24.0 } else { 32.0 });
        c.circular = item.kind == RowKind::Artist;
        c.active = item.active;
        c.selected = item.selected;
        if item.kind == RowKind::AlbumSong && item.number > 0 {
            c.text = item.number.to_string().into();
        }
        self.cover(id, at, c);
        let x = size + 32.0;
        let at = self.at(r, x, 0.0, r.w - x - 72.0, r.h);
        let info = if item.kind == RowKind::AlbumSong { item.extra.clone() } else { fmt::row_info(item) };
        self.row_texts(at, item, &info);
        self.ui.pop_alpha();
        let at = self.at(r, r.w - 60.0, (r.h - 48.0) / 2.0, 48.0, 48.0);
        self.icon_button("menu", at, IconButton::new(&icons::MORE_24), move |g| menu(g, list, row));
    }

    fn row_texts(&mut self, at: Rect, item: &ListRow, info: &coverture_ui::SharedString) {
        let (a, t, p) = (self.start(), self.ty, self.p);
        let color = if item.active { p.primary } else { p.on_surface };
        self.lines(at, a, &[
            (&fmt::title(item), t.title_medium, color),
            (info, t.body_medium, p.on_surface_variant),
        ]);
    }

    /// A song with a drag handle that can be swiped away.
    pub fn editable_row(&mut self, r: Rect, index: usize, item: &ListRow, ops: Ops, lifted: bool) {
        let p = self.p;
        let g = self.g.clone();
        let x = (ops.state)(&g).offset(index);
        self.ui.push_id(("edit", index));
        let id = self.ui.id("row");
        let body = r.translate(x, 0.0);
        self.ui.push_clip(if lifted { r.inset(-16.0, -16.0) } else { r }, 0.0);
        if x != 0.0 {
            // What is under the row: the delete action.
            self.ui.rect(r, 0.0, p.error);
            let mut at = self.at(r, r.w - 48.0, (r.h - 24.0) / 2.0, 24.0, 24.0);
            if (x > 0.0) != self.rtl {
                at = self.at(r, 24.0, (r.h - 24.0) / 2.0, 24.0, 24.0);
            }
            self.ui.icon(at, &icons::DELETE_24, p.on_error);
            self.ui.rect(body, 0.0, p.surface);
        }
        if lifted {
            self.ui.shadow(body, 0.0, 8.0, 0.0, Color::rgba(0, 0, 0, 0x44));
            self.ui.rect(body, 0.0, p.surface_container_high);
        }
        self.ink(id, body, 0.0, p.on_surface);
        let w = r.w;
        self.click(id, r, move |g| (ops.click)(g, index as i32)).drag(Axis::X, {
            let g = g.clone();
            move |e| Reorder::on_swipe(&g, ops, index, (ops.len)(&g), w, e.phase, e.pos.x - e.start.x, e.velocity.x)
        });
        let dim = item.dimmed && !item.active;
        self.ui.push_alpha(if dim { 0.5 } else { 1.0 });
        let at = self.at(body, 16.0, (r.h - 48.0) / 2.0, 48.0, 48.0);
        let mut c = Cover::new(&item.cover, MusicType::Song, self.corner(12.0), 24.0);
        c.active = item.active;
        c.selected = item.selected;
        self.cover(id, at, c);
        let at = self.at(body, 80.0, 0.0, r.w - 152.0, r.h);
        self.row_texts(at, item, &fmt::row_info(item));
        self.ui.pop_alpha();
        let at = self.at(body, r.w - 60.0, (r.h - 48.0) / 2.0, 48.0, 48.0);
        self.ui.icon(at.center(24.0, 24.0), &icons::HANDLE_24, p.on_surface_variant);
        let id = self.ui.id("handle");
        // Any direction: a row once held neither scrolls the list nor gets swiped away.
        self.ui.touch(id, at).grab(Axis::Both, move |e| {
            Reorder::on_handle(&g, ops, index, (ops.len)(&g), e.phase, e.pos.y - e.start.y)
        });
        self.ui.pop_clip();
        self.ui.pop_id();
    }
}
