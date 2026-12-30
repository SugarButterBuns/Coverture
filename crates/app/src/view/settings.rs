//! The settings pages and the about screen.

use std::rc::Rc;

use coverture_ui::{Align, Color, Icon, Rect, Scroll, SharedString};

use super::chrome::Toolbar;
use super::{Cx, Scrolls, icons};
use crate::contract::{AboutState, DialogKind, Screen, SettingsState};
use crate::handle::Globals;
use crate::i18n::tr_fmt;
use crate::theme::TOOLBAR_HEIGHT;

#[derive(Default)]
pub struct SettingsLocal {
    scrolls: Scrolls,
}

/// A preference with a list of values, chosen in a dialog.
pub struct ListPref {
    pub key: &'static str,
    pub title: &'static str,
    pub entries: &'static [&'static str],
    pub icons: &'static [&'static Icon],
    pub get: fn(&SettingsState) -> i32,
    pub set: fn(&SettingsState, i32),
}

static THEME: ListPref = ListPref {
    key: "KEY_THEME2",
    title: "set_theme",
    entries: &["set_theme_auto", "set_theme_day", "set_theme_night", "set_theme_oled"],
    icons: &[&icons::AUTO_24, &icons::LIGHT_24, &icons::DARK_24, &icons::OLED_24],
    get: SettingsState::get_theme,
    set: SettingsState::set_theme,
};
static BAR_ACTION: ListPref = ListPref {
    key: "auxio_bar_action",
    title: "set_bar_action",
    entries: &["set_action_mode_next", "set_action_mode_repeat", "lbl_shuffle"],
    icons: &[],
    get: SettingsState::get_bar_action,
    set: SettingsState::set_bar_action,
};
static PLAY_IN_LIST: ListPref = ListPref {
    key: "auxio_play_in_list_with",
    title: "set_play_in_list_with",
    entries: &[
        "set_play_song_from_all",
        "set_play_song_from_album",
        "set_play_song_from_artist",
        "set_play_song_from_genre",
        "set_play_song_by_itself",
    ],
    icons: &[],
    get: SettingsState::get_play_in_list_with,
    set: SettingsState::set_play_in_list_with,
};
static PLAY_IN_PARENT: ListPref = ListPref {
    key: "auxio_play_in_parent_with",
    title: "set_play_in_parent_with",
    entries: &[
        "set_play_song_none",
        "set_play_song_from_all",
        "set_play_song_from_album",
        "set_play_song_from_artist",
        "set_play_song_from_genre",
        "set_play_song_by_itself",
    ],
    icons: &[],
    get: SettingsState::get_play_in_parent_with,
    set: SettingsState::set_play_in_parent_with,
};
static COVER_MODE: ListPref = ListPref {
    key: "auxio_cover_mode2",
    title: "set_cover_mode",
    entries: &[
        "set_cover_mode_off",
        "set_cover_mode_save_space",
        "set_cover_mode_balanced",
        "set_cover_mode_high_quality",
        "set_cover_mode_as_is",
    ],
    icons: &[],
    get: SettingsState::get_cover_mode,
    set: SettingsState::set_cover_mode,
};
static REPLAY_GAIN: ListPref = ListPref {
    key: "auxio_replay_gain",
    title: "set_replay_gain_mode",
    entries: &[
        "set_replay_gain_mode_off",
        "set_replay_gain_mode_track",
        "set_replay_gain_mode_album",
        "set_replay_gain_mode_dynamic",
    ],
    icons: &[],
    get: SettingsState::get_replay_gain,
    set: SettingsState::set_replay_gain,
};

/// Opens the dialog of a list preference by its key.
pub fn open_list(g: &Globals, key: &str) {
    let all = [&THEME, &BAR_ACTION, &PLAY_IN_LIST, &PLAY_IN_PARENT, &COVER_MODE, &REPLAY_GAIN];
    if let Some(p) = all.into_iter().find(|p| p.key == key) {
        show_list(g, p);
    }
}
fn show_list(g: &Globals, p: &'static ListPref) {
    g.local.dialogs.list.set(Some(p));
    g.nav.set_dialog(DialogKind::IntList);
}

/// One line of a settings page.
enum Pref {
    Header(&'static str),
    /// Title, what a tap does. The summary's key is the title's with `_desc`.
    Action(&'static str, fn(&Globals)),
    Switch(&'static str, &'static str, fn(&SettingsState) -> bool, fn(&SettingsState, bool)),
    List(&'static ListPref),
    Accent,
}
use Pref::*;

type Row = (Option<&'static Icon>, Pref);

static ROOT: [Row; 8] = [
    (Some(&icons::ACCENT_24), Action("set_ui", |g| g.nav.invoke_navigate(Screen::SettingsUi))),
    (Some(&icons::CONFIG_24), Action("set_personalize", |g| g.nav.invoke_navigate(Screen::SettingsPersonalize))),
    (Some(&icons::SONG_24), Action("set_content", |g| g.nav.invoke_navigate(Screen::SettingsMusic))),
    (Some(&icons::PLAY_24), Action("set_audio", |g| g.nav.invoke_navigate(Screen::SettingsAudio))),
    (None, Header("set_library")),
    (None, Action("set_locations", |g| open(g, "auxio_music_dirs", DialogKind::Locations))),
    (None, Action("set_reindex", |g| g.settings.invoke_preference_clicked("auxio_reindex".into()))),
    (None, Action("set_rescan", |g| g.settings.invoke_preference_clicked("auxio_rescan".into()))),
];
static UI: [Row; 3] = [
    (Some(&icons::AUTO_24), List(&THEME)),
    (Some(&icons::ACCENT_DYNAMIC_24), Accent),
    (None, Switch("set_round_mode", "auxio_round_covers", SettingsState::get_round_mode, SettingsState::set_round_mode)),
];
static PERSONALIZE: [Row; 9] = [
    (None, Header("set_display")),
    (None, Action("set_lib_tabs", |g| open(g, "auxio_home_tabs", DialogKind::Tabs))),
    (None, List(&BAR_ACTION)),
    (
        None,
        Switch(
            "set_lockscreen_player",
            "coverture_lockscreen_player",
            SettingsState::get_lockscreen_player,
            SettingsState::set_lockscreen_player,
        ),
    ),
    (None, Header("set_behavior")),
    (None, List(&PLAY_IN_LIST)),
    (None, List(&PLAY_IN_PARENT)),
    (None, Switch("set_keep_shuffle", "KEY_KEEP_SHUFFLE", SettingsState::get_keep_shuffle, SettingsState::set_keep_shuffle)),
    (None, Switch("set_task_exit", "auxio_task_exit", SettingsState::get_task_exit, SettingsState::set_task_exit)),
];
static MUSIC: [Row; 8] = [
    (None, Header("set_music")),
    (None, Switch("set_observing", "auxio_observing", SettingsState::get_observing, SettingsState::set_observing)),
    (None, Action("set_separators", |g| open(g, "auxio_separators", DialogKind::Separators))),
    (
        None,
        Switch(
            "set_intelligent_sorting",
            "auxio_auto_sort_names",
            SettingsState::get_auto_sort_names,
            SettingsState::set_auto_sort_names,
        ),
    ),
    (
        None,
        Switch(
            "set_hide_collaborators",
            "auxio_hide_collaborators",
            SettingsState::get_hide_collaborators,
            SettingsState::set_hide_collaborators,
        ),
    ),
    (None, Header("set_images")),
    (None, List(&COVER_MODE)),
    (None, Switch("set_square_covers", "auxio_square_covers", SettingsState::get_square_covers, SettingsState::set_square_covers)),
];
static AUDIO: [Row; 8] = [
    (None, Header("set_playback")),
    (
        None,
        Switch(
            "set_headset_autoplay",
            "auxio_headset_autoplay",
            SettingsState::get_headset_autoplay,
            SettingsState::set_headset_autoplay,
        ),
    ),
    (None, Switch("set_rewind_prev", "KEY_PREV_REWIND", SettingsState::get_rewind_prev, SettingsState::set_rewind_prev)),
    (None, Switch("set_repeat_pause", "KEY_LOOP_PAUSE", SettingsState::get_repeat_pause, SettingsState::set_repeat_pause)),
    (
        None,
        Switch(
            "set_remember_pause",
            "auxio_remember_pause",
            SettingsState::get_remember_pause,
            SettingsState::set_remember_pause,
        ),
    ),
    (None, Header("set_replay_gain")),
    (None, List(&REPLAY_GAIN)),
    (None, Action("set_pre_amp", |g| open(g, "auxio_pre_amp", DialogKind::PreAmp))),
];

fn open(g: &Globals, key: &str, dialog: DialogKind) {
    g.settings.invoke_preference_clicked(key.into());
    g.nav.set_dialog(dialog);
}

impl Cx<'_, '_> {
    fn page_frame(&mut self, r: Rect, title: SharedString, scroll: &Scroll) {
        let bar = self.app_bar(Rect { h: self.inset.top + TOOLBAR_HEIGHT, ..r }, scroll.offset() > 0.0);
        self.toolbar(bar, Toolbar { nav: Some((&icons::BACK_24, |g| g.nav.invoke_back())), ..self.plain_toolbar(title) });
    }

    pub fn settings(&mut self, r: Rect, page: Screen, bottom: f32) {
        let g = self.g.clone();
        let scroll = self.page_scroll(page);
        let (title, rows): (_, &'static [Row]) = match page {
            Screen::SettingsUi => ("set_ui", &UI),
            Screen::SettingsPersonalize => ("set_personalize", &PERSONALIZE),
            Screen::SettingsMusic => ("set_content", &MUSIC),
            Screen::SettingsAudio => ("set_audio", &AUDIO),
            _ => ("set_root_title", &ROOT),
        };
        // With an icon in any row, all titles line up behind it.
        let text_x = if rows.iter().any(|r| r.0.is_some()) { 72.0 } else { 16.0 };
        let texts: Vec<(SharedString, SharedString, f32)> = rows
            .iter()
            .map(|(_, pref)| {
                let desc = |t: &str| self.tr(&format!("{t}_desc"));
                let (title, summary) = match pref {
                    Header(t) => return (self.tr(t), "".into(), 48.0),
                    Action(t, _) | Switch(t, ..) => (self.tr(t), desc(t)),
                    List(l) => {
                        let i = (l.get)(&g.settings) as usize;
                        (self.tr(l.title), l.entries.get(i).map(|k| self.tr(k)).unwrap_or_default())
                    }
                    Accent => {
                        let accents = g.settings.get_accents();
                        let a = coverture_ui::Model::row_data(&accents, g.settings.get_accent() as usize);
                        (self.tr("set_accent"), a.map(|a| self.tr(&a.name_key)).unwrap_or_default())
                    }
                };
                let w = r.w - text_x - 16.0 - if matches!(pref, Switch(..)) { 68.0 } else { 0.0 };
                let h = self.ui.text_height(&title, &self.ty.body_large, w)
                    + if summary.is_empty() { 0.0 } else { 2.0 + self.ui.text_height(&summary, &self.ty.body_medium, w) };
                (title, summary, (h + 32.0).max(72.0))
            })
            .collect();
        let length = texts.iter().map(|t| t.2).sum::<f32>() + bottom;
        let mut view = r;
        view.cut_top(self.inset.top + TOOLBAR_HEIGHT);
        self.ui.push_id(page);
        self.page(view, &scroll, length, |cx, mut col| {
            for (i, ((icon, pref), (title, summary, h))) in rows.iter().zip(&texts).enumerate() {
                let row = col.cut_top(*h);
                if let Header(_) = pref {
                    let at = cx.at(row, text_x, 16.0, row.w - text_x - 16.0, 32.0);
                    cx.txt(at, title, cx.ty.label_large_em, cx.p.primary);
                    continue;
                }
                let icon = match pref {
                    List(l) if !l.icons.is_empty() => l.icons.get((l.get)(&cx.g.settings) as usize).copied(),
                    _ => *icon,
                };
                cx.pref_row(i, row, text_x, icon, title, summary, pref);
            }
        });
        self.ui.pop_id();
        self.page_frame(r, self.tr(title), &scroll);
    }

    /// The scroll position of a page; it starts at the top unless one comes back to it.
    fn page_scroll(&mut self, page: Screen) -> Rc<Scroll> {
        let local = &self.g.local.settings;
        let scroll = local.scrolls.get(page as u32);
        let id = self.ui.id(("open", page));
        if self.ui.state(id, || true).replace(false) && self.g.nav.get_direction() > 0 {
            scroll.set(0.0);
        }
        scroll
    }

    #[allow(clippy::too_many_arguments)]
    fn pref_row(
        &mut self,
        key: usize,
        r: Rect,
        text_x: f32,
        icon: Option<&'static Icon>,
        title: &SharedString,
        summary: &SharedString,
        pref: &'static Pref,
    ) {
        let p = self.p;
        let id = self.ui.id(key);
        self.ink(id, r, 0.0, p.on_surface);
        if let Some(i) = icon {
            let at = self.at(r, 24.0, (r.h - 24.0) / 2.0, 24.0, 24.0);
            self.ui.icon(at, i, p.on_surface_variant);
        }
        let mut w = r.w - text_x - 16.0;
        if let Switch(_, _, get, _) = pref {
            w -= 68.0;
            let at = self.at(r, r.w - 68.0, 0.0, 52.0, r.h);
            self.switch(id, at, get(&self.g.settings), true);
        }
        let (t, a) = (self.ty, self.start());
        let h1 = self.ui.text_height(title, &t.body_large, w);
        let h2 = if summary.is_empty() { 0.0 } else { 2.0 + self.ui.text_height(summary, &t.body_medium, w) };
        let mut at = self.at(r, text_x, (r.h - h1 - h2) / 2.0, w, h1 + h2);
        self.ui.paragraph(at.cut_top(h1), title, &t.body_large, a, p.on_surface);
        if h2 > 0.0 {
            at.cut_top(2.0);
            self.ui.paragraph(at, summary, &t.body_medium, a, p.on_surface_variant);
        }
        self.click(id, r, move |g| match pref {
            Header(_) => {}
            Action(_, f) => f(g),
            Switch(_, key, get, set) => {
                let on = !get(&g.settings);
                set(&g.settings, on);
                g.settings.invoke_bool_changed((*key).into(), on);
            }
            List(l) => show_list(g, l),
            Accent => open(g, "auxio_accent2", DialogKind::Accent),
        });
    }

    pub fn about(&mut self, r: Rect, bottom: f32) {
        let g = self.g.clone();
        let s: &AboutState = &g.about;
        let scroll = self.page_scroll(Screen::About);
        let count = |key: &str, n: i32| tr_fmt(key, &[&n.to_string()]);
        type Item = (&'static Icon, SharedString, Option<&'static str>);
        let cards: [(Option<&str>, Vec<Item>); 4] = [
            (None, vec![
                (&icons::CODE_24, self.tr("lbl_code"), Some("code")),
                (&icons::HELP_24, self.tr("lbl_wiki"), Some("wiki")),
                (&icons::LICENSE_24, self.tr("lbl_licenses"), Some("licenses")),
            ]),
            (Some("lbl_author"), vec![
                (&icons::PERSON_24, self.tr("lbl_coverture_author_name"), Some("profile")),
                (&icons::DONATE_24, self.tr("lbl_donate_auxio"), Some("donate")),
            ]),
            (Some("lbl_feedback"), vec![(&icons::FEATURE_REQUEST_24, self.tr("lbl_github"), Some("github"))]),
            (Some("lbl_library_counts"), vec![
                (&icons::SONG_24, count("fmt_lib_song_count", s.get_songs()), None),
                (&icons::ALBUM_24, count("fmt_lib_album_count", s.get_albums()), None),
                (&icons::ARTIST_24, count("fmt_lib_artist_count", s.get_artists()), None),
                (&icons::GENRE_24, count("fmt_lib_genre_count", s.get_genres()), None),
                (&icons::TIME_24, tr_fmt("fmt_lib_total_duration", &[&s.get_total_duration()]), None),
                (&icons::FILE_24, tr_fmt("fmt_lib_total_size", &[&s.get_total_size()]), None),
            ]),
        ];
        let (t, p) = (self.ty, self.p);
        let w = r.w - 32.0;
        let item_h = |cx: &Self, text: &SharedString| (cx.ui.text_height(text, &t.body_large, w - 72.0) + 24.0).max(48.0);
        let desc = self.tr("info_app_desc");
        let desc_h = self.ui.text_height(&desc, &t.body_large, w);
        let version_h = self.line_h(&t.body_large) + self.line_h(&t.body_small);
        let head_h = 64.0 + desc_h + 12.0 + version_h.max(24.0) + 16.0;
        let heights: Vec<f32> = cards
            .iter()
            .map(|(title, items)| {
                let top = if title.is_some() { 48.0 } else { head_h };
                top + items.iter().map(|i| item_h(self, &i.1)).sum::<f32>() + 4.0
            })
            .collect();
        let length = heights.iter().sum::<f32>() + 16.0 * 5.0 + bottom;
        let mut view = r;
        view.cut_top(self.inset.top + TOOLBAR_HEIGHT);
        self.page(view, &scroll, length, |cx, col| {
            let mut col = col.inset(16.0, 0.0);
            for ((title, items), h) in cards.iter().zip(&heights) {
                col.cut_top(16.0);
                let mut card = col.cut_top(*h);
                cx.card(card, false);
                match title {
                    Some(t) => {
                        let row = card.cut_top(48.0);
                        cx.header_text(row, &cx.tr(t));
                    }
                    None => {
                        card.cut_top(16.0);
                        let name = cx.tr("info_app_name");
                        let nw = cx.ui.text_width(&name, &t.title_large_em);
                        let row = card.cut_top(48.0).center(64.0 + nw, 48.0);
                        let logo = cx.at(row, 0.0, 0.0, 48.0, 48.0);
                        cx.ui.rect(logo, 24.0, Color::rgb(0xDC, 0xEB, 0xFF));
                        cx.ui.push_clip(logo, 24.0);
                        cx.ui.icon_colored(logo.center(72.0, 72.0), &icons::LAUNCHER_FOREGROUND);
                        cx.ui.pop_clip();
                        let at = cx.at(row, 64.0, 0.0, nw, 48.0);
                        cx.txt(at, &name, t.title_large_em, p.on_surface);
                        cx.ui.paragraph(card.cut_top(desc_h), &desc, &t.body_large, Align::Center, p.on_surface);
                        card.cut_top(12.0);
                        let row = card.cut_top(version_h.max(24.0));
                        let at = cx.at(row, 16.0, (row.h - 24.0) / 2.0, 24.0, 24.0);
                        cx.ui.icon(at, &icons::ABOUT_24, p.on_surface_variant);
                        let at = cx.at(row, 56.0, 0.0, row.w - 72.0, row.h);
                        let a = cx.start();
                        cx.lines(at, a, &[
                            (&cx.tr("lbl_version"), t.body_large, p.on_surface),
                            (&s.get_version(), t.body_small, p.on_surface_variant),
                        ]);
                        card.cut_top(16.0);
                    }
                }
                for (icon, text, link) in items {
                    let row = card.cut_top(item_h(cx, text));
                    if let Some(link) = *link {
                        let id = cx.ui.id(link);
                        cx.ink(id, row, 0.0, p.on_surface);
                        cx.click(id, row, move |g| g.about.invoke_open_link(link.into()));
                    }
                    let at = cx.at(row, 16.0, (row.h - 24.0) / 2.0, 24.0, 24.0);
                    cx.ui.icon(at, icon, p.on_surface_variant);
                    let at = cx.at(row, 56.0, 12.0, row.w - 72.0, row.h - 24.0);
                    let h = cx.ui.text_height(text, &t.body_large, at.w);
                    cx.para(at.center(at.w, h), text, t.body_large, p.on_surface);
                }
            }
        });
        self.page_frame(r, self.tr("lbl_about"), &scroll);
    }
}
