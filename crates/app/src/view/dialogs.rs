//! The modal layer: item menu and sort sheets, and all dialogs.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use coverture_ui::text::Wrap;
use coverture_ui::{Align, Axis, Color, DragPhase, Family, Model, ModelRc, Rect, Scroll, SharedString, TextStyle};

use super::basics::{Field, IconButton, Kind};
use super::chrome::Dialog;
use super::cover::Cover;
use super::home::tab_label;
use super::settings::ListPref;
use super::{Cx, Glide, fmt, icons};
use crate::contract::*;
use crate::handle::Globals;
use crate::i18n::tr_fmt;

/// A setting's setter, for lists of similar settings.
type Setter<T> = fn(&SettingsState, T);

#[derive(Default)]
pub struct DialogLocal {
    pub list: Cell<Option<&'static ListPref>>,
    /// The scroll position of the open dialog's content.
    pub scroll: Rc<Scroll>,
    across: Rc<Scroll>,
    /// How far a sheet is pulled down.
    pub pull: Glide,
    open: Cell<(DialogKind, Duration)>,
    accent: Cell<i32>,
    extras: Cell<bool>,
    /// The library tab being moved: where it was, and where it is now.
    tab: Cell<(i32, i32)>,
}

/// Closes the dialog as the user's cancel (scrim, back, Cancel button).
pub fn dismiss(g: &Globals) {
    g.nav.set_dialog(DialogKind::None);
    g.nav.invoke_dismiss_dialog();
}
fn close(g: &Globals) {
    g.nav.set_dialog(DialogKind::None);
}

impl Cx<'_, '_> {
    /// Whatever dialog is open, over everything else.
    pub fn dialogs(&mut self) {
        let g = self.g.clone();
        let local = &g.local.dialogs;
        let kind = g.nav.get_dialog();
        let now = self.ui.now();
        let (was, mut since) = local.open.get();
        if was != kind {
            since = now;
            local.open.set((kind, now));
            local.scroll.set(0.0);
            local.across.set(0.0);
            local.pull.value.set(0.0);
            local.accent.set(g.settings.get_accent());
            local.extras.set(false);
        }
        if kind == DialogKind::None {
            return;
        }
        // Appears over 150 ms; it can be used from the first frame on.
        let t = if self.still() { 1.0 } else { (now.saturating_sub(since).as_secs_f32() / 0.15).min(1.0) };
        if t < 1.0 {
            self.ui.keep_animating();
        }
        let t = 1.0 - (1.0 - t) * (1.0 - t);
        self.ui.push_id(("dialog", kind));
        let scrim = self.ui.id("scrim");
        let win = self.win;
        self.ui.rect(win, 0.0, Color::rgba(0, 0, 0, 0x52).fade(t));
        self.click(scrim, win, dismiss).opaque();
        match kind {
            DialogKind::None => {}
            DialogKind::Menu => self.item_menu(t),
            DialogKind::Sort => self.sort_sheet(t),
            _ => {
                self.ui.push_alpha(t);
                self.centered_dialog(kind);
                self.ui.pop_alpha();
            }
        }
        self.ui.pop_id();
    }

    fn item_menu(&mut self, t: f32) {
        let g = self.g.clone();
        let s = &g.menu;
        let item = s.get_item();
        let items = s.get_items();
        let (ty, p) = (self.ty, self.p);
        let texts = [
            (self.tr(&s.get_type_key()), ty.label_medium_em, p.secondary),
            (fmt::title(&item), ty.title_large_em, p.on_surface),
            (fmt::row_info(&item), ty.body_large, p.on_surface_variant),
        ];
        let head = texts.iter().filter(|l| !l.0.is_empty()).map(|l| self.line_h(&l.1)).sum::<f32>().max(64.0);
        let length = head + 16.0 + 1.0 + 16.0 + items.row_count() as f32 * 48.0 + self.inset.bottom;
        self.bottom_sheet(length, t, |cx, mut col| {
            let row = col.cut_top(head);
            let at = cx.at(row, 16.0, (head - 64.0) / 2.0, 64.0, 64.0);
            let mut c = Cover::new(&item.cover, item.r#type, cx.corner(16.0), 32.0);
            c.circular = item.r#type == MusicType::Artist;
            let id = cx.ui.id("cover");
            cx.cover(id, at, c);
            let at = cx.at(row, 96.0, 0.0, row.w - 112.0, head);
            let a = cx.start();
            cx.lines(at, a, &texts.each_ref().map(|(t, s, c)| (t, *s, *c)));
            col.cut_top(16.0);
            let line = col.cut_top(1.0);
            cx.divider(line);
            col.cut_top(8.0);
            for (i, it) in items.iter().enumerate() {
                let row = col.cut_top(48.0);
                let id = cx.ui.id(("item", i));
                if it.enabled {
                    cx.ink(id, row, 0.0, p.on_surface);
                }
                cx.ui.push_alpha(if it.enabled { 1.0 } else { 0.38 });
                let at = cx.at(row, 16.0, 12.0, 24.0, 24.0);
                cx.ui.icon(at, it.icon, p.on_surface_variant);
                let at = cx.at(row, 56.0, 0.0, row.w - 72.0, 48.0);
                cx.txt(at, &cx.tr(&it.label_key), ty.body_large, p.on_surface);
                cx.ui.pop_alpha();
                if it.enabled {
                    let action = it.action.clone();
                    cx.click(id, row, move |g| {
                        close(g);
                        g.menu.invoke_action(action.clone());
                    });
                }
            }
        });
    }

    fn sort_sheet(&mut self, t: f32) {
        let g = self.g.clone();
        let s = &g.sort;
        let (ty, p) = (self.ty, self.p);
        let modes: Vec<SortOption> = s.get_modes().iter().collect();
        let length = 40.0 + modes.len() as f32 * 48.0 + 1.0 + 48.0 + 40.0 + 72.0 + self.inset.bottom;
        self.bottom_sheet(length, t, |cx, mut col| {
            let row = col.cut_top(40.0);
            cx.txt(row.inset(24.0, 0.0), &cx.tr("lbl_sort_mode"), ty.title_large_em, p.on_surface);
            for m in &modes {
                let row = col.cut_top(48.0);
                let id = cx.ui.id(("mode", m.id));
                let at = cx.at(row, 8.0, 0.0, 48.0, 48.0);
                cx.radio(id, at, s.get_selected_mode() == m.id);
                let at = cx.at(row, 56.0, 0.0, row.w - 72.0, 48.0);
                cx.txt(at, &cx.tr(&m.key), ty.body_large, p.on_surface);
                let mode = m.id;
                cx.click(id, row, move |g| g.sort.set_selected_mode(mode));
            }
            let line = col.cut_top(1.0);
            cx.divider(line);
            cx.header_text(col.cut_top(48.0), &cx.tr("lbl_sort_direction"));
            let options = [cx.tr("lbl_sort_asc"), cx.tr("lbl_sort_dsc")];
            let row = col.cut_top(40.0).inset(16.0, 0.0);
            cx.button_group("direction", row, &options, s.get_direction(), false, |g, i| g.sort.set_direction(i));
            col.cut_top(16.0);
            let row = col.cut_top(40.0);
            let (ok, cancel) = (cx.tr("lbl_ok"), cx.tr("lbl_cancel"));
            let (w1, w2) = (cx.button_width(&ok, Kind::Text, false), cx.button_width(&cancel, Kind::Text, false));
            let at = cx.at(row, row.w - 16.0 - w1, 0.0, w1, 40.0);
            cx.button("ok", at, &ok, None, Kind::Text, true, None, |g| {
                close(g);
                g.sort.invoke_apply(g.sort.get_selected_mode(), g.sort.get_direction());
            });
            let at = cx.at(row, row.w - 24.0 - w1 - w2, 0.0, w2, 40.0);
            cx.button("cancel", at, &cancel, None, Kind::Text, true, None, close);
        });
    }

    fn centered_dialog(&mut self, kind: DialogKind) {
        let g = self.g.clone();
        let w = (self.win.w - 48.0).min(560.0);
        let (ty, p) = (self.ty, self.p);
        let (ok, cancel) = (self.tr("lbl_ok"), self.tr("lbl_cancel"));
        match kind {
            DialogKind::PlaylistName => {
                let s = &g.playlist;
                let title = self.tr(if s.get_renaming() { "lbl_rename_playlist" } else { "lbl_new_playlist" });
                let mut d = Dialog::new(title, 56.0)
                    .confirm(ok, |g| g.playlist.invoke_confirm_name(g.playlist.get_name()))
                    .cancel(cancel, dismiss);
                if let Some(c) = &mut d.confirm {
                    c.1 = s.get_name_valid();
                }
                self.dialog(d, |cx, r| {
                    cx.text_field("name", r.inset(24.0, 0.0), Field {
                        value: s.get_name(),
                        label: None,
                        placeholder: Some(s.get_placeholder()),
                        error: None,
                        read_only: false,
                        on_edit: Rc::new(|g, t| {
                            g.playlist.set_name(t.clone());
                            g.playlist.invoke_name_edited(t);
                        }),
                        on_accept: Rc::new(|g, t| {
                            if g.playlist.get_name_valid() {
                                g.playlist.invoke_confirm_name(t);
                            }
                        }),
                    });
                });
            }
            DialogKind::DeletePlaylist => {
                let text = tr_fmt("fmt_deletion_info", &[&g.playlist.get_playlist_name()]);
                let d = Dialog::new(self.tr("lbl_confirm_delete_playlist"), self.ui.text_height(&text, &ty.body_large, w - 48.0))
                    .confirm(self.tr("lbl_delete"), |g| g.playlist.invoke_confirm_delete())
                    .cancel(cancel, dismiss);
                self.dialog(d, |cx, r| {
                    cx.para(r.inset(24.0, 0.0), &text, ty.body_large, p.on_surface_variant);
                });
            }
            DialogKind::ExportPlaylist => {
                let s = &g.playlist;
                let d = Dialog::new(self.tr("lbl_export_playlist"), 48.0 + 40.0 + 56.0)
                    .confirm(self.tr("lbl_export"), |g| {
                        g.playlist.invoke_confirm_export(g.playlist.get_path_style(), g.playlist.get_windows_paths())
                    })
                    .cancel(cancel, dismiss);
                self.dialog(d, |cx, mut r| {
                    cx.txt(r.cut_top(48.0).inset(24.0, 0.0), &cx.tr("lbl_path_style"), ty.label_large_em, p.secondary);
                    let options = [cx.tr("lbl_path_style_relative"), cx.tr("lbl_path_style_absolute")];
                    let row = r.cut_top(40.0).inset(24.0, 0.0);
                    cx.button_group("style", row, &options, s.get_path_style(), true, |g, i| g.playlist.set_path_style(i));
                    r.cut_top(8.0);
                    let row = r.cut_top(48.0);
                    cx.check_row("windows", row, &cx.tr("lbl_windows_paths"), s.get_windows_paths(), |g, on| {
                        g.playlist.set_windows_paths(on)
                    });
                });
            }
            DialogKind::AddToPlaylist | DialogKind::MusicChoices => {
                let with_new = kind == DialogKind::AddToPlaylist;
                let choices = g.playlist.get_choices();
                let title = if with_new { "lbl_playlists".into() } else { g.playlist.get_picker_title_key() };
                let n = choices.row_count() + usize::from(with_new);
                let mut d = Dialog::new(self.tr(&title), n as f32 * 64.0).cancel(cancel, dismiss);
                d.limit = self.win.h * 0.55;
                self.dialog(d, |cx, mut r| {
                    if with_new {
                        let row = r.cut_top(64.0);
                        let id = cx.ui.id("new");
                        cx.ink(id, row, 0.0, p.on_surface);
                        let at = cx.at(row, 24.0, 8.0, 48.0, 48.0);
                        cx.ui.rect(at, cx.corner(12.0), p.surface_container);
                        cx.ui.icon(at.center(24.0, 24.0), &icons::ADD_24, p.on_surface);
                        let at = cx.at(row, 88.0, 0.0, row.w - 104.0, 64.0);
                        cx.txt(at, &cx.tr("lbl_new_playlist"), ty.title_medium, p.on_surface);
                        cx.click(id, row, |g| g.playlist.invoke_new_playlist());
                    }
                    for i in 0..choices.row_count() {
                        let row = r.cut_top(64.0);
                        if !cx.ui.is_visible(row) {
                            continue;
                        }
                        let Some(c) = choices.row_data(i) else { continue };
                        let id = cx.ui.id(("choice", c.id));
                        cx.ink(id, row, 0.0, p.on_surface);
                        let at = cx.at(row, 24.0, 8.0, 48.0, 48.0);
                        let mut cover = Cover::new(&c.cover, c.r#type, cx.corner(12.0), 24.0);
                        cover.circular = c.r#type == MusicType::Artist;
                        cx.cover(id, at, cover);
                        let at = cx.at(row, 88.0, 0.0, row.w - 104.0, 64.0);
                        cx.txt(at, &fmt::title(&c), ty.title_medium, p.on_surface);
                        let choice = c.id;
                        cx.click(id, row, move |g| g.playlist.invoke_choose(choice));
                    }
                });
            }
            DialogKind::SongDetail => {
                let props: Vec<PropertyRow> = g.song_detail.get_properties().iter().collect();
                let n = props.len() as f32;
                let mut d = Dialog::new(self.tr("lbl_props"), 8.0 + n * 72.0 - 16.0).confirm(ok, close);
                d.limit = self.win.h * 0.6;
                self.dialog(d, |cx, r| {
                    let mut col = r.inset(24.0, 0.0);
                    col.cut_top(8.0);
                    for (i, prop) in props.iter().enumerate() {
                        cx.text_field(("prop", i), col.cut_top(56.0), Field {
                            value: prop.value.clone(),
                            label: Some(cx.tr(&prop.name_key)),
                            placeholder: None,
                            error: None,
                            read_only: true,
                            on_edit: Rc::new(|_, _| {}),
                            on_accept: Rc::new(|_, _| {}),
                        });
                        col.cut_top(16.0);
                    }
                });
            }
            DialogKind::Accent => self.accent_dialog(w),
            DialogKind::IntList => {
                let Some(l) = g.local.dialogs.list.get() else { return };
                let d = Dialog::new(self.tr(l.title), l.entries.len() as f32 * 56.0).cancel(cancel, close);
                self.dialog(d, |cx, mut r| {
                    for (i, key) in l.entries.iter().enumerate() {
                        let row = r.cut_top(56.0);
                        let id = cx.ui.id(("entry", i));
                        let at = cx.at(row, 12.0, 4.0, 48.0, 48.0);
                        cx.radio(id, at, (l.get)(&cx.g.settings) == i as i32);
                        let mut x = 64.0;
                        if let Some(icon) = l.icons.get(i) {
                            let at = cx.at(row, x, 16.0, 24.0, 24.0);
                            cx.ui.icon(at, icon, p.on_surface);
                            x = 100.0;
                        }
                        let at = cx.at(row, x, 0.0, row.w - x - 20.0, 56.0);
                        cx.txt(at, &cx.tr(key), ty.body_large, p.on_surface);
                        cx.click(id, row, move |g| {
                            (l.set)(&g.settings, i as i32);
                            g.settings.invoke_int_changed(l.key.into(), i as i32);
                            close(g);
                        });
                    }
                });
            }
            DialogKind::Tabs => self.tabs_dialog(),
            DialogKind::Separators => {
                let warning = self.tr("set_separators_warning");
                let warn_h = self.ui.text_height(&warning, &ty.body_small, w - 48.0);
                let d = Dialog::new(self.tr("set_separators"), 5.0 * 48.0 + warn_h)
                    .confirm(ok, |g| {
                        g.settings.invoke_separators_changed(g.settings.get_separators());
                        close(g);
                    })
                    .cancel(cancel, close);
                let on: ModelRc<bool> = g.settings.get_separators();
                self.dialog(d, |cx, mut r| {
                    let keys = ["comma", "semicolon", "slash", "plus", "and"];
                    for (i, key) in keys.iter().enumerate() {
                        let row = r.cut_top(48.0);
                        let label = cx.tr(&format!("set_separators_{key}"));
                        cx.check_row(key, row, &label, on.row_data(i).unwrap_or(false), move |g, v| {
                            g.settings.get_separators().set_row_data(i, v)
                        });
                    }
                    cx.para(r.inset(24.0, 0.0), &warning, ty.body_small, p.on_surface_variant);
                });
            }
            DialogKind::PreAmp => self.pre_amp_dialog(w),
            DialogKind::Locations => self.locations_dialog(w),
            DialogKind::ErrorDetails => {
                let d = Dialog::new(self.tr("lbl_error_info"), 240.0)
                    .confirm(self.tr("lbl_report"), |g| g.error.invoke_report())
                    .cancel(ok, close);
                self.dialog(d, |cx, r| {
                    let card = r.inset(24.0, 0.0);
                    cx.card(card, true);
                    let style = TextStyle { spacing: 0.0, ..ty.body_small }.with_family(Family::Monospace);
                    // Fonts have no glyph for a tab.
                    let trace: SharedString = cx.g.error.get_trace().replace('\t', "    ").into();
                    let text = cx.ui.layout(&trace, &style, Wrap::Words(f32::MAX, Align::Left));
                    let (tw, th) = (text.width, text.height);
                    let (across, down) = (cx.g.local.dialogs.across.clone(), cx.ui.id("down"));
                    let down = cx.ui.state(down, Scroll::new).borrow().clone();
                    let ids = (cx.ui.id("x"), cx.ui.id("y"));
                    cx.ui.begin_scroll(ids.0, card, &across, Axis::X, tw + 24.0);
                    let wide = Rect { w: card.w.max(tw + 24.0), ..card };
                    cx.ui.begin_scroll(ids.1, wide, &down, Axis::Y, th + 24.0);
                    let at = Rect::new(card.x + 12.0, card.y + 12.0, tw, th);
                    cx.ui.draw_layout(at, text, Align::Left, p.on_surface);
                    cx.ui.end_scroll();
                    cx.ui.end_scroll();
                    let at = Rect::new(card.right() - 52.0, card.bottom() - 52.0, 48.0, 48.0);
                    let b = IconButton { kind: Kind::Tonal, ..IconButton::new(&icons::COPY_24) };
                    cx.icon_button("copy", at, b, |g| g.error.invoke_copy());
                });
            }
            DialogKind::Message => {
                let s = &g.message;
                let text = fmt::or_key(&s.get_message(), &s.get_message_key());
                let title = self.tr(&s.get_title_key());
                let mut d = Dialog::new(title, self.ui.text_height(&text, &ty.body_medium, w - 48.0)).confirm(
                    self.tr(&s.get_confirm_key()),
                    |g| {
                        close(g);
                        g.message.invoke_confirm();
                    },
                );
                let cancel = s.get_cancel_key();
                if !cancel.is_empty() {
                    d = d.cancel(self.tr(&cancel), close);
                }
                self.dialog(d, |cx, r| {
                    cx.para(r.inset(24.0, 0.0), &text, ty.body_medium, p.on_surface_variant);
                });
            }
            DialogKind::None | DialogKind::Menu | DialogKind::Sort => {}
        }
    }

    /// A checkbox with its label; the whole row can be tapped.
    fn check_row(&mut self, key: &str, r: Rect, label: &SharedString, on: bool, f: impl Fn(&Globals, bool) + 'static) {
        let id = self.ui.id(key);
        let at = self.at(r, 12.0, (r.h - 48.0) / 2.0, 48.0, 48.0);
        self.check_box(id, at, on);
        let at = self.at(r, 60.0, 0.0, r.w - 84.0, r.h);
        self.txt(at, label, self.ty.body_large, self.p.on_surface);
        self.click(id, r, move |g| f(g, !on));
    }

    fn accent_dialog(&mut self, w: f32) {
        let accents: Vec<AccentChoice> = self.g.settings.get_accents().iter().collect();
        let picked = self.g.local.dialogs.accent.get();
        let columns = (((w - 32.0) / 56.0).floor() as usize).max(1);
        let lines = accents.len().div_ceil(columns);
        let d = Dialog::new(self.tr("set_accent"), lines as f32 * 56.0 + 32.0)
            .confirm(self.tr("lbl_ok"), |g| {
                let a = g.local.dialogs.accent.get();
                g.settings.set_accent(a);
                g.settings.invoke_int_changed("auxio_accent2".into(), a);
                close(g);
            })
            .cancel(self.tr("lbl_cancel"), close);
        self.dialog(d, |cx, mut r| {
            for (line, row) in accents.chunks(columns).enumerate() {
                let area = r.cut_top(56.0).center(columns as f32 * 56.0, 56.0);
                for (c, a) in row.iter().enumerate() {
                    let i = (line * columns + c) as i32;
                    let cell = cx.at(area, c as f32 * 56.0, 0.0, 56.0, 56.0);
                    let dot = cell.center(40.0, 40.0);
                    cx.ui.rect(dot, 20.0, a.primary);
                    if i == picked {
                        cx.ui.border(dot, 20.0, 3.0, cx.p.on_surface);
                    }
                    if a.dynamic {
                        cx.ui.icon(dot.center(24.0, 24.0), &icons::ACCENT_DYNAMIC_24, Color::WHITE);
                    } else if i == picked {
                        cx.ui.icon(dot.center(24.0, 24.0), &icons::CHECK_24, Color::WHITE);
                    }
                    let id = cx.ui.id(("accent", i));
                    cx.click(id, cell, move |g| {
                        g.local.dialogs.accent.set(i);
                        coverture_ui::mark_dirty();
                    });
                }
            }
            if let Some(a) = accents.get(picked as usize) {
                cx.txt_center(r.cut_top(32.0), &cx.tr(&a.name_key), cx.ty.body_large, cx.p.on_surface);
            }
        });
    }

    fn tabs_dialog(&mut self) {
        let tabs: Vec<TabSetting> = self.g.settings.get_tabs().iter().collect();
        let n = tabs.len() as i32;
        let d = Dialog::new(self.tr("set_lib_tabs"), n as f32 * 56.0)
            .confirm(self.tr("lbl_ok"), |g| {
                g.settings.invoke_tabs_changed(g.settings.get_tabs());
                close(g);
            })
            .cancel(self.tr("lbl_cancel"), close);
        self.dialog(d, |cx, mut r| {
            for (i, tab) in tabs.iter().enumerate() {
                let row = r.cut_top(56.0);
                let label = cx.tr(tab_label(tab.kind));
                let kind = tab.kind;
                cx.check_row(tab_label(kind), row, &label, tab.visible, move |g, on| {
                    g.settings.get_tabs().set_row_data(i, TabSetting { kind, visible: on })
                });
                let at = cx.at(row, row.w - 60.0, 0.0, 48.0, 56.0);
                cx.ui.icon(at.center(24.0, 24.0), &icons::HANDLE_24, cx.p.on_surface);
                let id = cx.ui.id(("handle", kind));
                let g = cx.g.clone();
                // Every step swaps the held tab with a neighbour.
                cx.ui.touch(id, at).grab(Axis::Both, move |e| {
                    let at = &g.local.dialogs.tab;
                    if e.phase == DragPhase::Start {
                        at.set((i as i32, i as i32));
                    }
                    let (from, mut now) = at.get();
                    let want = (from + ((e.pos.y - e.start.y) / 56.0).round() as i32).clamp(0, n - 1);
                    let tabs = g.settings.get_tabs();
                    while now != want {
                        let next = now + (want - now).signum();
                        if let (Some(a), Some(b)) = (tabs.row_data(now as usize), tabs.row_data(next as usize)) {
                            tabs.set_row_data(now as usize, b);
                            tabs.set_row_data(next as usize, a);
                        }
                        now = next;
                    }
                    at.set((from, now));
                });
            }
        });
    }

    fn pre_amp_dialog(&mut self, w: f32) {
        let (ty, p) = (self.ty, self.p);
        let warning = self.tr("set_pre_amp_warning");
        let title_h = self.line_h(&ty.title_medium);
        let warn_h = self.ui.text_height(&warning, &ty.body_small, w - 48.0);
        let mut d = Dialog::new(self.tr("set_pre_amp"), 2.0 * (title_h + 48.0) + warn_h)
            .confirm(self.tr("lbl_ok"), |g| {
                let s = &g.settings;
                s.invoke_float_changed("auxio_pre_amp_with".into(), s.get_pre_amp_with());
                s.invoke_float_changed("auxio_pre_amp_without".into(), s.get_pre_amp_without());
                close(g);
            })
            .cancel(self.tr("lbl_cancel"), close);
        d.neutral = Some((self.tr("lbl_reset"), true, Box::new(|g| {
            g.settings.set_pre_amp_with(0.0);
            g.settings.set_pre_amp_without(0.0);
        })));
        self.dialog(d, |cx, r| {
            let mut col = r.inset(24.0, 0.0);
            let s = &cx.g.clone().settings;
            let rows: [(&str, f32, Setter<f32>); 2] = [
                ("set_pre_amp_with", s.get_pre_amp_with(), SettingsState::set_pre_amp_with),
                ("set_pre_amp_without", s.get_pre_amp_without(), SettingsState::set_pre_amp_without),
            ];
            for (key, value, set) in rows {
                cx.txt(col.cut_top(title_h), &cx.tr(key), ty.title_medium, p.on_surface);
                let row = col.cut_top(48.0);
                let at = cx.at(row, 0.0, 0.0, row.w - 72.0, 48.0);
                cx.slider(key, at, (-15.0, 15.0, 0.1), value, move |g, v, _| set(&g.settings, v));
                let db = (value.abs() * 10.0).round() / 10.0;
                let text = tr_fmt(if value >= 0.0 { "fmt_db_pos" } else { "fmt_db_neg" }, &[&db.to_string()]);
                let at = cx.at(row, row.w - 64.0, 0.0, 64.0, 48.0);
                let a = cx.end();
                cx.ui.text(at, &text, &ty.body_small, a, p.on_surface);
            }
            cx.para(col, &warning, ty.body_small, p.on_surface_variant);
        });
    }

    fn locations_dialog(&mut self, w: f32) {
        let g = self.g.clone();
        let s = &g.settings;
        let (ty, p) = (self.ty, self.p);
        let picker = s.get_locations_mode() == 0;
        let include = s.get_filter_mode() == 0;
        let extras = g.local.dialogs.extras.get();
        let mode_text = self.tr(if picker { "lng_file_picker" } else { "lng_system_database" });
        let filter_text = self.tr(if include { "lng_include_folders" } else { "lng_exclude_folders" });
        let height = |cx: &Self, t: &SharedString| cx.ui.text_height(t, &ty.body_small, w - 48.0);
        let (mode_h, filter_h) = (height(self, &mode_text), height(self, &filter_text));
        let granted = s.get_storage_granted();
        let folders = |rows: &ModelRc<LocationRow>| 48.0 + rows.row_count().max(1) as f32 * 48.0;
        let (music, filtered) = (s.get_music_locations(), s.get_filtered_locations());
        let switches: [(&'static str, bool, Setter<bool>); 3] = [
            ("set_with_hidden", s.get_with_hidden(), SettingsState::set_with_hidden),
            ("set_exclude_non_music", s.get_exclude_non_music(), SettingsState::set_exclude_non_music),
            ("set_saf_multithread", s.get_saf_multithread(), SettingsState::set_saf_multithread),
        ];
        let switches = switches.map(|(key, on, set)| {
            let (title, summary) = (self.tr(key), self.tr(&format!("{key}_desc")));
            let h1 = self.ui.text_height(&title, &ty.body_large, w - 116.0);
            let h2 = self.ui.text_height(&summary, &ty.body_medium, w - 116.0);
            (key, on, set, title, summary, h1, h2)
        });
        let switch_h = |h1: f32, h2: f32| (h1 + h2 + 24.0).max(72.0);
        let mut length = 48.0 + 40.0 + mode_h + 1.0 + folders(&music) + 1.0 + 48.0;
        if !granted {
            length += 88.0;
        }
        if extras {
            length += 48.0 + 40.0 + filter_h + folders(&filtered) + 1.0;
            length += switches.iter().map(|s| switch_h(s.5, s.6)).sum::<f32>();
        }
        let mut d = Dialog::new(self.tr("set_locations"), length)
            .confirm(self.tr("lbl_save"), |g| {
                let s = &g.settings;
                s.invoke_int_changed("auxio_locations_mode".into(), s.get_locations_mode());
                s.invoke_int_changed("auxio_filter_mode".into(), s.get_filter_mode());
                s.invoke_bool_changed("auxio_with_hidden".into(), s.get_with_hidden());
                s.invoke_bool_changed("auxio_exclude_non_music".into(), s.get_exclude_non_music());
                s.invoke_bool_changed("auxio_saf_multithread".into(), s.get_saf_multithread());
                s.invoke_locations_saved();
                close(g);
            })
            .cancel(self.tr("lbl_cancel"), close);
        d.limit = self.win.h * 0.62;
        self.dialog(d, |cx, mut col| {
            let head = |cx: &mut Self, r: Rect, key: &str| {
                cx.txt(r.inset(24.0, 0.0), &cx.tr(key), ty.label_large_em, p.secondary);
            };
            head(cx, col.cut_top(48.0), "set_load_from");
            let options = [cx.tr("set_file_picker"), cx.tr("set_system_database")];
            let row = col.cut_top(40.0).inset(24.0, 0.0);
            cx.button_group("mode", row, &options, i32::from(!picker), true, |g, i| {
                if g.settings.get_locations_mode() != i {
                    g.settings.set_locations_mode(i);
                    g.settings.invoke_locations_mode_changed(i);
                }
            });
            cx.para(col.cut_top(mode_h).inset(24.0, 0.0), &mode_text, ty.body_small, p.on_surface_variant);
            if !granted {
                let mut card = col.cut_top(88.0).inset(24.0, 0.0);
                card.cut_top(12.0);
                card.cut_bottom(4.0);
                cx.card(card, true);
                let (title, text) = if picker {
                    ("set_grant_storage_anyway", "lng_grant_storage_anyway")
                } else {
                    ("set_grant_storage", "lng_grant_storage_required")
                };
                let at = cx.at(card, 16.0, 0.0, card.w - 60.0, card.h);
                let a = cx.start();
                cx.lines(at, a, &[
                    (&cx.tr(title), ty.body_large, p.on_surface),
                    (&cx.tr(text), ty.body_small, p.on_surface_variant),
                ]);
                let at = cx.at(card, card.w - 36.0, (card.h - 20.0) / 2.0, 20.0, 20.0);
                cx.ui.icon(at, &icons::OPEN_20, p.on_surface);
                let id = cx.ui.id("grant");
                cx.ink(id, card, 12.0, p.on_surface);
                cx.click(id, card, |g| g.settings.invoke_grant_storage());
            }
            let line = col.cut_top(1.0);
            cx.divider(line);
            cx.folders(col.cut_top(folders(&music)), "set_folders_to_load", &music, false);
            let line = col.cut_top(1.0);
            cx.divider(line);
            let row = col.cut_top(48.0);
            let id = cx.ui.id("extras");
            cx.ink(id, row, 0.0, p.on_surface);
            cx.txt(row.inset(24.0, 0.0), &cx.tr("set_extra_settings"), ty.title_small_em, p.on_surface);
            let at = cx.at(row, row.w - 48.0, 12.0, 24.0, 24.0);
            cx.ui.icon_turned(at, &icons::DOWN_24, p.on_surface, if extras { 180.0 } else { 0.0 });
            cx.click(id, row, move |g| {
                g.local.dialogs.extras.set(!extras);
                coverture_ui::mark_dirty();
            });
            if !extras {
                return;
            }
            head(cx, col.cut_top(48.0), "set_filter_mode");
            let options = [cx.tr("set_include"), cx.tr("set_exclude")];
            let row = col.cut_top(40.0).inset(24.0, 0.0);
            cx.button_group("filter", row, &options, i32::from(!include), true, |g, i| g.settings.set_filter_mode(i));
            cx.para(col.cut_top(filter_h).inset(24.0, 0.0), &filter_text, ty.body_small, p.on_surface_variant);
            cx.folders(col.cut_top(folders(&filtered)), "set_filtered_folders", &filtered, true);
            let line = col.cut_top(1.0);
            cx.divider(line);
            for (key, on, set, title, summary, h1, h2) in &switches {
                let row = col.cut_top(switch_h(*h1, *h2));
                let id = cx.ui.id(*key);
                cx.ink(id, row, 0.0, p.on_surface);
                let mut at = cx.at(row, 24.0, (row.h - h1 - h2) / 2.0, row.w - 116.0, h1 + h2);
                cx.para(at.cut_top(*h1), title, ty.body_large, p.on_surface);
                cx.para(at, summary, ty.body_medium, p.on_surface_variant);
                let at = cx.at(row, row.w - 76.0, 0.0, 52.0, row.h);
                cx.switch(id, at, *on, true);
                let (set, on) = (*set, *on);
                cx.click(id, row, move |g| set(&g.settings, !on));
            }
        });
    }

    fn folders(&mut self, mut r: Rect, title: &str, rows: &ModelRc<LocationRow>, filtered: bool) {
        let (ty, p) = (self.ty, self.p);
        self.ui.push_id(("folders", filtered));
        let row = r.cut_top(48.0);
        let at = self.at(row, 24.0, 0.0, row.w - 96.0, 48.0);
        self.txt(at, &self.tr(title), ty.label_large_em, p.secondary);
        let at = self.at(row, row.w - 60.0, 0.0, 48.0, 48.0);
        self.icon_button("add", at, IconButton::new(&icons::ADD_24), move |g| g.settings.invoke_add_location(filtered));
        if rows.row_count() == 0 {
            self.txt(r.inset(24.0, 0.0), &self.tr("lbl_no_folders"), ty.body_large, p.on_surface_variant);
        }
        for (i, folder) in rows.iter().enumerate() {
            let row = r.cut_top(48.0);
            let at = self.at(row, 24.0, 0.0, row.w - 96.0, 48.0);
            self.txt(at, &folder.path, ty.body_large, p.on_surface);
            let at = self.at(row, row.w - 60.0, 0.0, 48.0, 48.0);
            self.icon_button(("remove", i), at, IconButton::new(&icons::DELETE_24), move |g| {
                g.settings.invoke_remove_location(filtered, i as i32)
            });
        }
        self.ui.pop_id();
    }
}
