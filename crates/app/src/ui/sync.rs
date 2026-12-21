//! View model state → UI globals, and one-shot event handling.

use coverture_core::model::MusicType as CoreType;
use coverture_core::text::Text;
use coverture_core::vm::detail::DetailKind;
use coverture_core::vm::home::{IndexerIndicator, Outer};
use coverture_core::vm::music::PlaylistDecision;
use coverture_core::vm::playback::{OpenPanel, PickerKind, PlaybackDecision};
use coverture_core::vm::{DetailPickerViewModel, PlaybackPickerViewModel, Show};
use musikr::Uid;
use playback::{ActionMode, RepeatMode as CoreRepeat};
use slint::{ComponentHandle, Global, Image, ModelRc, SharedString, VecModel};

use super::covers::{self, Waiter};
use super::rows::Spec;
use super::{Binding, Choice, NavEntry, dirty};
use crate::generated::palettes::{ACCENTS, BlackOverrides, Scheme};
use crate::support;
use crate::*;

pub(crate) fn tr(t: &Text) -> SharedString {
    t.resolve(&*crate::i18n::localizer()).into()
}

pub(crate) fn core_type(t: HomeTabKind) -> CoreType {
    match t {
        HomeTabKind::Songs => CoreType::Songs,
        HomeTabKind::Albums => CoreType::Albums,
        HomeTabKind::Artists => CoreType::Artists,
        HomeTabKind::Genres => CoreType::Genres,
        HomeTabKind::Playlists => CoreType::Playlists,
    }
}

pub(crate) fn tab_kind(t: CoreType) -> HomeTabKind {
    match t {
        CoreType::Songs => HomeTabKind::Songs,
        CoreType::Albums => HomeTabKind::Albums,
        CoreType::Artists => HomeTabKind::Artists,
        CoreType::Genres => HomeTabKind::Genres,
        CoreType::Playlists => HomeTabKind::Playlists,
    }
}

pub(crate) fn type_index(t: CoreType) -> usize {
    CoreType::ALL.iter().position(|x| *x == t).unwrap_or(0)
}

pub(crate) fn detail_type(k: DetailKind) -> MusicType {
    match k {
        DetailKind::Album => MusicType::Album,
        DetailKind::Artist => MusicType::Artist,
        DetailKind::Genre => MusicType::Genre,
        DetailKind::Playlist => MusicType::Playlist,
    }
}

/// Fill a window's `PlaybackState` from the playback view model (shared by the main and the
/// lockscreen windows).
pub(crate) fn fill_playback<C>(c: &C, vm: &coverture_core::vm::PlaybackViewModel, waiter: impl Fn() -> Waiter)
where
    C: ComponentHandle,
    for<'a> PlaybackState<'a>: Global<'a, C>,
{
    let ps = c.global::<PlaybackState>();
    let now = vm.now_playing();
    ps.set_has_song(now.is_some());
    let Some(now) = now else {
        ps.set_playing(false);
        ps.set_cover(Image::default());
        return;
    };
    ps.set_title(tr(&now.title));
    ps.set_artist(tr(&now.artists));
    ps.set_album(tr(&now.album));
    ps.set_parent_name(tr(&vm.parent_title()));
    ps.set_playing(vm.is_playing());
    ps.set_repeat(match vm.repeat_mode() {
        CoreRepeat::None => RepeatMode::None,
        CoreRepeat::All => RepeatMode::All,
        CoreRepeat::Track => RepeatMode::Track,
    });
    ps.set_shuffled(vm.is_shuffled());
    ps.set_bar_action(match vm.secondary_action().mode {
        ActionMode::Next => BarAction::Next,
        ActionMode::Repeat => BarAction::Repeat,
        ActionMode::Shuffle => BarAction::Shuffle,
    });
    ps.set_duration_ds(now.duration_ds as i32);
    let c = covers::covers();
    ps.set_cover(now.cover.as_ref().map(|r| c.get(r, covers::LARGE, false, waiter())).unwrap_or_default());
    let pager = vm.pager();
    let neighbour = |i: Option<usize>| -> Option<Image> {
        let t = pager.queue.get(i?)?;
        let np = coverture_core::vm::playback::NowPlaying::of(t);
        Some(np.cover.as_ref().map(|r| c.get(r, covers::LARGE, false, waiter())).unwrap_or_default())
    };
    let prev = neighbour(pager.index.checked_sub(1));
    let next = neighbour(Some(pager.index + 1));
    ps.set_has_prev(prev.is_some());
    ps.set_has_next(next.is_some());
    ps.set_prev_cover(prev.unwrap_or_default());
    ps.set_next_cover(next.unwrap_or_default());
    fill_position(&ps, vm);
}

pub(crate) fn fill_position(ps: &PlaybackState<'_>, vm: &coverture_core::vm::PlaybackViewModel) {
    let pos = vm.position_ds();
    let (elapsed, duration) = vm.position_text();
    ps.set_position_ds(pos as i32);
    ps.set_position_text(elapsed.into());
    ps.set_duration_text(duration.into());
}

impl Binding {
    pub(crate) fn sync(&self, ui: &AppWindow, bits: u32) {
        if bits & (dirty::THEME | dirty::SETTINGS) != 0 {
            self.sync_theme(ui);
        }
        if bits & dirty::SETTINGS != 0 {
            self.sync_settings(ui);
        }
        if bits & dirty::LIBRARY != 0 {
            let square = self.rt.settings().force_square_covers();
            let bg = argb_bytes(self.theme_config().scheme().surface);
            covers::covers().set_style(bg, square);
            covers::covers().set_revision(self.rt.settings().revision());
        }
        if bits == dirty::ALL {
            self.set_models(ui);
        }
        if bits & dirty::MUSIC != 0 {
            self.sync_music(ui);
        }
        // Playback changes (play/pause, seek, song change) only move the "now playing" row
        // highlight in the lists; their contents are rebuilt for their own events only.
        if bits & (dirty::HOME | dirty::PLAYBACK | dirty::LIBRARY) != 0 {
            self.sync_home(ui, bits);
        }
        if bits & dirty::LIST != 0 {
            self.sync_list(ui);
        }
        if bits & (dirty::DETAIL | dirty::PLAYBACK | dirty::COVERS) != 0 {
            self.sync_detail(ui, bits & dirty::DETAIL != 0, bits);
        }
        if bits & (dirty::SEARCH | dirty::PLAYBACK) != 0 {
            self.sync_search(ui, bits);
        }
        if bits & (dirty::PLAYBACK | dirty::COVERS) != 0 {
            self.sync_playback(ui);
        }
        if bits & (dirty::QUEUE | dirty::LIBRARY) != 0 {
            self.sync_queue(ui, bits & dirty::LIBRARY != 0);
        }
        if bits & (dirty::PICKER | dirty::CHOICES) != 0 {
            self.sync_picker(ui);
        }
    }

    // --- theme & settings ---

    pub(crate) fn sync_theme(&self, ui: &AppWindow) {
        let cfg = self.theme_config();
        support::apply_theme(ui, &cfg);
        let bg = argb_bytes(cfg.scheme().surface);
        covers::covers().set_style(bg, self.rt.settings().force_square_covers());
        ui.global::<SettingsState>().set_accents(ModelRc::new(VecModel::from(support::accent_choices(&cfg))));
        self.st.borrow_mut().theme = cfg;
    }

    pub(crate) fn sync_settings(&self, ui: &AppWindow) {
        use coverture_core::vm::about::{PrefKind, PrefScreen, screen};
        let ss = ui.global::<SettingsState>();
        let s = self.rt.settings();
        // Int lists: UI index = position in the pref's entries.
        for scr in [PrefScreen::Ui, PrefScreen::Personalize, PrefScreen::Audio, PrefScreen::Music] {
            for cat in screen(scr) {
                for p in cat.prefs {
                    match p.kind {
                        PrefKind::IntList { entries, .. } => {
                            let v = self.settings.int_value(p);
                            let i = entries.iter().position(|(_, e)| *e == v).unwrap_or(0) as i32;
                            match p.key {
                                "KEY_THEME2" => ss.set_theme(i),
                                "auxio_bar_action" => ss.set_bar_action(i),
                                "auxio_play_in_list_with" => ss.set_play_in_list_with(i),
                                "auxio_play_in_parent_with" => ss.set_play_in_parent_with(i),
                                "auxio_cover_mode2" => ss.set_cover_mode(i),
                                "auxio_replay_gain" => ss.set_replay_gain(i),
                                _ => {}
                            }
                        }
                        PrefKind::Switch { .. } => {
                            let v = self.settings.bool_value(p);
                            match p.key {
                                "KEY_BLACK_THEME" => ss.set_black_theme(v),
                                "auxio_round_covers" => ss.set_round_mode(v),
                                "coverture_lockscreen_player" => ss.set_lockscreen_player(v),
                                "KEY_KEEP_SHUFFLE" => ss.set_keep_shuffle(v),
                                "auxio_task_exit" => ss.set_task_exit(v),
                                "auxio_observing" => ss.set_observing(v),
                                "auxio_auto_sort_names" => ss.set_auto_sort_names(v),
                                "auxio_hide_collaborators" => ss.set_hide_collaborators(v),
                                "auxio_square_covers" => ss.set_square_covers(v),
                                "auxio_headset_autoplay" => ss.set_headset_autoplay(v),
                                "KEY_PREV_REWIND" => ss.set_rewind_prev(v),
                                "KEY_LOOP_PAUSE" => ss.set_repeat_pause(v),
                                "auxio_remember_pause" => ss.set_remember_pause(v),
                                _ => {}
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
        // The accent index is a position in `accents` (the dynamic accent is last).
        ss.set_accent(s.accent().0.clamp(0, ACCENTS.len() as i32 - 1));
        let tabs: Vec<TabSetting> =
            s.home_tabs().iter().map(|t| TabSetting { kind: tab_kind(t.kind), visible: t.visible }).collect();
        ss.set_tabs(ModelRc::new(VecModel::from(tabs)));
        let seps = coverture_core::vm::dialogs::SeparatorsDialog::load(s);
        ss.set_separators(ModelRc::new(VecModel::from(seps.checked.to_vec())));
        let pre = coverture_core::vm::dialogs::PreAmpDialog::load(s);
        ss.set_pre_amp_with(pre.with);
        ss.set_pre_amp_without(pre.without);
        self.sync_locations(ui);
        let about = ui.global::<AboutState>();
        about.set_version(self.st.borrow().version.clone().into());
    }

    /// The locations dialog state (the open dialog's, else the saved settings).
    pub(crate) fn sync_locations(&self, ui: &AppWindow) {
        use coverture_core::vm::dialogs::{LocationList, LocationsDialog};
        let ss = ui.global::<SettingsState>();
        let dialog = self.st.borrow().locations.clone().unwrap_or_else(|| LocationsDialog::new(&self.rt));
        let fp = dialog.is_file_picker();
        ss.set_locations_mode(if fp { 0 } else { 1 });
        ss.set_filter_mode(if dialog.is_include_mode() { 0 } else { 1 });
        let (hidden, multi, non_music) = dialog.switches();
        ss.set_with_hidden(hidden);
        ss.set_saf_multithread(multi);
        ss.set_exclude_non_music(non_music);
        let rows = |l: LocationList| -> ModelRc<LocationRow> {
            let v: Vec<LocationRow> = dialog.list(l).into_iter().map(|i| LocationRow { path: i.display.into() }).collect();
            ModelRc::new(VecModel::from(v))
        };
        ss.set_music_locations(rows(LocationList::Include));
        ss.set_filtered_locations(rows(if fp { LocationList::Exclude } else { LocationList::Filter }));
        ss.set_storage_granted(dialog.layout().permission_card.is_none());
    }

    // --- music: indexing, decisions, toasts ---

    fn sync_music(&self, ui: &AppWindow) {
        let music = &self.vms.music;
        let hs = ui.global::<HomeState>();
        let info = match self.vms.home.indexer_indicator() {
            IndexerIndicator::Hidden => IndexingInfo::default(),
            IndexerIndicator::Indeterminate => IndexingInfo { state: 1, current: 0, total: 0, error_key: "".into() },
            IndexerIndicator::Progress { loaded, explored } => {
                IndexingInfo { state: 1, current: loaded as i32, total: explored as i32, error_key: "".into() }
            }
            IndexerIndicator::Error(e) => {
                self.st.borrow_mut().error = Some(coverture_core::vm::dialogs::ErrorDetailsDialog { error: e.clone() });
                ui.global::<ErrorState>().set_trace(e.details.trim_end().into());
                IndexingInfo { state: 2, current: 0, total: 0, error_key: "err_index_failed".into() }
            }
        };
        hs.set_indexing(info);
        let about = ui.global::<AboutState>();
        if let Some(s) = music.statistics() {
            about.set_songs(s.songs as i32);
            about.set_albums(s.albums as i32);
            about.set_artists(s.artists as i32);
            about.set_genres(s.genres as i32);
            about.set_total_duration(coverture_core::format::duration_ms(s.duration_ms, false).into());
            about.set_total_size(coverture_core::format::file_size(s.total_size_bytes).into());
        }
        if let Some(m) = music.playlist_message.consume() {
            self.snackbar(&m.text());
        }
        if let Some(d) = music.playlist_decision.consume() {
            self.open_decision(ui, d);
        }
    }

    fn open_decision(&self, ui: &AppWindow, d: PlaylistDecision) {
        let picker = &self.vms.picker;
        let pd = ui.global::<PlaylistDialogState>();
        let nav = ui.global::<Nav>();
        match d {
            PlaylistDecision::New { songs, template, reason } => {
                picker.set_pending_playlist(&songs, template.clone(), reason);
                self.st.borrow_mut().renaming = false;
                pd.set_renaming(false);
                pd.set_name(template.unwrap_or_default().into());
                pd.set_placeholder(picker.pending_new().map(|p| p.preferred_name).unwrap_or_default().into());
                pd.set_name_valid(picker.new_can_confirm());
                nav.set_dialog(DialogKind::PlaylistName);
            }
            PlaylistDecision::Rename { playlist, template, apply_songs, reason } => {
                picker.set_playlist_to_rename(&playlist, &apply_songs, template, reason);
                let Some(p) = picker.pending_rename() else { return };
                self.st.borrow_mut().renaming = true;
                pd.set_renaming(true);
                pd.set_name(p.initial_name.clone().into());
                pd.set_placeholder(p.initial_name.into());
                pd.set_name_valid(picker.rename_can_confirm());
                nav.set_dialog(DialogKind::PlaylistName);
            }
            PlaylistDecision::Import { target } => self.vms.music.pick_and_import(target),
            PlaylistDecision::Export(uid) => {
                picker.set_playlist_to_export(&uid);
                let cfg = picker.export_config();
                pd.set_path_style(if cfg.absolute { 1 } else { 0 });
                pd.set_windows_paths(cfg.windows_paths);
                pd.set_playlist_name(self.playlist_name(&uid).into());
                nav.set_dialog(DialogKind::ExportPlaylist);
            }
            PlaylistDecision::Delete(uid) => {
                picker.set_playlist_to_delete(&uid);
                if picker.delete_message().is_none() {
                    return;
                }
                pd.set_playlist_name(self.playlist_name(&uid).into());
                nav.set_dialog(DialogKind::DeletePlaylist);
            }
            PlaylistDecision::Add(songs) => {
                picker.set_songs_to_add(&songs);
                if picker.songs_to_add().is_none() {
                    return;
                }
                self.st.borrow_mut().choice = Some(Choice::AddToPlaylist);
                self.fill_choices(ui);
                nav.set_dialog(DialogKind::AddToPlaylist);
            }
        }
    }

    fn playlist_name(&self, uid: &Uid) -> String {
        self.rt
            .library()
            .and_then(|l| l.find_playlist(uid).map(|p| coverture_core::format::name(&p.name)))
            .map(|t| self.rt_resolve(&t))
            .unwrap_or_default()
    }

    /// Open a choice, replacing the previous one and its subscription.
    fn set_choice(&self, choice: Choice, sub: coverture_core::util::Subscription) {
        let mut st = self.st.borrow_mut();
        st.choice = Some(choice);
        st.choice_sub = Some(sub);
    }

    /// Fill `PlaylistDialogState.choices` for the open choice dialog.
    pub(crate) fn fill_choices(&self, ui: &AppWindow) {
        let st = self.st.borrow();
        let specs: Vec<Spec> = match &st.choice {
            None => Vec::new(),
            Some(Choice::AddToPlaylist) => self
                .vms
                .picker
                .choices()
                .into_iter()
                .map(|c| {
                    let mut s = Spec::from_row(&c.row, false);
                    if c.already_added {
                        s.subtitle = Text::res("lng_playlist_added");
                    }
                    s
                })
                .collect(),
            Some(Choice::Artist(p)) => p.choices().iter().map(|r| Spec::from_row(r, false)).collect(),
            Some(Choice::Play(p)) => p.choices().iter().map(|r| Spec::from_row(r, false)).collect(),
        };
        let title = match &st.choice {
            Some(Choice::Artist(p)) => p.title(),
            Some(Choice::Play(p)) => p.title(),
            _ => Text::res("lbl_playlists"),
        };
        drop(st);
        ui.global::<PlaylistDialogState>().set_picker_title_key(tr(&title));
        self.choice_rows.set_specs(specs);
    }

    // --- home ---

    fn sync_home(&self, ui: &AppWindow, bits: u32) {
        let home = &self.vms.home;
        let hs = ui.global::<HomeState>();
        let lib = home.library();
        if bits & (dirty::HOME | dirty::LIBRARY) == 0 {
            // Playback only.
            self.sync_home_active(lib.as_ref());
            return;
        }
        if home.recreate_tabs.consume().is_some() {
            hs.set_current_tab(0);
            home.synchronize_tab_position(0);
        }
        let tabs = home.tabs();
        if self.st.borrow().tabs != tabs {
            let kinds: Vec<HomeTabKind> = tabs.iter().map(|t| tab_kind(*t)).collect();
            hs.set_tabs(ModelRc::new(VecModel::from(kinds)));
            let cur = tabs.iter().position(|t| *t == home.current_tab()).unwrap_or(0);
            hs.set_current_tab(cur as i32);
            self.st.borrow_mut().tabs = tabs;
        }
        for kind in CoreType::ALL {
            // A list only changes with update instructions (`invalidate`); other home events
            // (tab position, fast scrolling) leave it alone. A library reload rebuilds all.
            let changed = home.take_instructions(kind).is_some();
            if !changed && bits & dirty::LIBRARY == 0 {
                continue;
            }
            let model = &self.home_rows[type_index(kind)];
            if kind == CoreType::Playlists {
                let specs: Vec<Spec> = home.rows(kind).iter().map(|r| Spec::from_row(r, false)).collect();
                model.set_specs(specs);
            } else {
                model.set_lazy(lib.clone(), home.list(kind));
            }
        }
        self.sync_home_active(lib.as_ref());
        hs.set_no_music(home.is_empty());
        if let Some(outer) = home.show_outer.consume() {
            self.push(
                ui,
                match outer {
                    Outer::Settings => Screen::Settings,
                    Outer::About => Screen::About,
                },
                None,
            );
        }
        if home.choose_music_locations.consume().is_some() {
            self.open_locations(ui);
        }
    }

    /// The "now playing" highlight of every home list.
    fn sync_home_active(&self, lib: Option<&musikr::Library>) {
        let home = &self.vms.home;
        for kind in CoreType::ALL {
            let music = home.playing(kind, &self.vms.playback).music;
            let uid = music.zip(lib).map(|(m, l)| m.uid(l));
            self.home_rows[type_index(kind)].set_active_item(music, uid);
        }
    }

    // --- selection & menus ---

    fn sync_list(&self, ui: &AppWindow) {
        let list = &self.vms.list;
        let selected = list.selected();
        ui.global::<Selection>().set_count(selected.len() as i32);
        for m in self.models() {
            m.set_selected(&selected);
        }
        if let Some(menu) = list.menu.peek()
            && let Some(vm) = self.vms.open_menu(menu)
        {
            self.show_menu(ui, vm);
        }
    }

    pub(crate) fn show_menu(&self, ui: &AppWindow, vm: coverture_core::vm::MenuViewModel) {
        let ms = ui.global::<MenuState>();
        let h = &vm.header;
        ms.set_type_key(tr(&h.kind));
        let ty = match &vm.menu().target {
            coverture_core::vm::list::MenuTarget::Album(_) => MusicType::Album,
            coverture_core::vm::list::MenuTarget::Artist(_) => MusicType::Artist,
            coverture_core::vm::list::MenuTarget::Genre(_) => MusicType::Genre,
            coverture_core::vm::list::MenuTarget::Playlist(_) => MusicType::Playlist,
            _ => MusicType::Song,
        };
        let cover = h
            .cover
            .as_ref()
            .map(|r| covers::covers().get(r, covers::SMALL, h.circular, Waiter::Flag(self.pending.clone(), dirty::COVERS)))
            .unwrap_or_default();
        ms.set_item(ListRow {
            kind: RowKind::Song,
            r#type: ty,
            title: tr(&h.name),
            subtitle: tr(&h.info),
            info: InfoKind::Text,
            cover,
            ..Default::default()
        });
        let icons = ui.global::<Icons>();
        let items: Vec<MenuItem> = vm
            .entries
            .iter()
            .map(|e| {
                let (action, icon) = menu_action_info(e.action, &icons);
                MenuItem { action: action.into(), label_key: tr(&e.title), icon, enabled: e.enabled }
            })
            .collect();
        ms.set_items(ModelRc::new(VecModel::from(items)));
        self.st.borrow_mut().menu = Some(vm);
        ui.global::<Nav>().set_dialog(DialogKind::Menu);
    }

    // --- detail ---

    fn current_detail(&self) -> Option<(DetailKind, Uid)> {
        self.st.borrow().nav.last().and_then(|e| e.detail)
    }

    /// `bits`: DETAIL rebuilds everything, COVERS the header, PLAYBACK only the highlight.
    fn sync_detail(&self, ui: &AppWindow, events: bool, bits: u32) {
        let detail = &self.vms.detail;
        if events && let Some(show) = detail.to_show.consume() {
            self.handle_show(ui, show);
        }
        if bits & (dirty::DETAIL | dirty::COVERS) == 0 {
            if let Some((kind, _)) = self.current_detail() {
                let active = detail.playing(kind, &self.vms.playback).music.zip(detail.library()).map(|(m, l)| m.uid(&l));
                self.detail_rows.set_active(active);
            }
            return;
        }
        if bits & dirty::DETAIL != 0 && self.st.borrow().song_detail {
            match detail.song_properties() {
                Some(props) => {
                    let rows: Vec<PropertyRow> = props
                        .iter()
                        .map(|p| PropertyRow {
                            name_key: tr(&p.name),
                            value: match &p.subtitle {
                                Some(s) => format!("{} ({})", tr(&p.value), tr(s)).into(),
                                None => tr(&p.value),
                            },
                        })
                        .collect();
                    ui.global::<SongDetailState>().set_properties(ModelRc::new(VecModel::from(rows)));
                }
                None => {
                    self.st.borrow_mut().song_detail = false;
                    if ui.global::<Nav>().get_dialog() == DialogKind::SongDetail {
                        ui.global::<Nav>().set_dialog(DialogKind::None);
                    }
                }
            }
        }
        let Some((kind, _uid)) = self.current_detail() else { return };
        let Some(view) = detail.view(kind) else {
            // The item disappeared: navigate up.
            if events {
                self.pop(ui);
            }
            return;
        };
        let editing = kind == DetailKind::Playlist && detail.is_editing();
        let ds = ui.global::<DetailState>();
        let h = &view.header;
        let cover = h
            .cover
            .as_ref()
            .map(|r| covers::covers().get(r, covers::LARGE, h.circular, Waiter::Flag(self.pending.clone(), dirty::COVERS)))
            .unwrap_or_default();
        ds.set_header(crate::DetailHeader {
            r#type: detail_type(kind),
            type_key: tr(&h.kind),
            // The editing toolbar adds "Editing …" itself (Str.fmt_editing).
            name: tr(&h.name),
            name_key: "".into(),
            subhead: h.subhead.as_ref().map(tr).unwrap_or_default(),
            info: InfoKind::Text,
            count_a: 0,
            count_b: 0,
            date: tr(&h.info),
            extra: "".into(),
            cover,
            playable: h.playable,
        });
        ds.set_editing(editing);
        if bits & dirty::DETAIL != 0 {
            let specs: Vec<Spec> = view.items.iter().map(|i| Spec::from_item(i, editing)).collect();
            let _ = detail.take_instructions(kind);
            self.detail_rows.set_specs(specs);
        }
        let lib = detail.library();
        let active = detail.playing(kind, &self.vms.playback).music.zip(lib).map(|(m, l)| m.uid(&l));
        self.detail_rows.set_active(active);
        self.st.borrow_mut().detail_uid = Some(h.uid);
    }

    fn handle_show(&self, ui: &AppWindow, show: Show) {
        let detail = &self.vms.detail;
        let target = match show {
            Show::SongDetails(uid) => {
                if detail.set_song(&uid) {
                    self.st.borrow_mut().song_detail = true;
                    ui.global::<Nav>().set_dialog(DialogKind::SongDetail);
                    self.pending.mark(dirty::DETAIL);
                }
                return;
            }
            Show::SongArtistDecision(uid) | Show::AlbumArtistDecision(uid) => {
                let picker = DetailPickerViewModel::new(&self.rt, &uid);
                let p = self.pending.clone();
                let sub = picker.notifier().subscribe(move |_| p.mark(dirty::CHOICES));
                self.set_choice(Choice::Artist(picker), sub);
                self.fill_choices(ui);
                ui.global::<Nav>().set_dialog(DialogKind::MusicChoices);
                return;
            }
            Show::AlbumDetails(u) | Show::SongAlbumDetails { album: u, .. } => (DetailKind::Album, u),
            Show::ArtistDetails(u) => (DetailKind::Artist, u),
            Show::GenreDetails(u) => (DetailKind::Genre, u),
            Show::PlaylistDetails(u) => (DetailKind::Playlist, u),
        };
        // Leaving the playback panel for a detail screen.
        ui.invoke_collapse_sheet();
        self.push(ui, Screen::Detail, Some(target));
    }

    /// Point the detail view model at a screen.
    pub(crate) fn load_detail(&self, kind: DetailKind, uid: &Uid) -> bool {
        let d = &self.vms.detail;
        match kind {
            DetailKind::Album => d.set_album(uid),
            DetailKind::Artist => d.set_artist(uid),
            DetailKind::Genre => d.set_genre(uid),
            DetailKind::Playlist => d.set_playlist(uid),
        }
    }

    pub(crate) fn push(&self, ui: &AppWindow, screen: Screen, detail: Option<(DetailKind, Uid)>) {
        {
            let mut st = self.st.borrow_mut();
            if st.nav.last() == Some(&NavEntry { screen, detail }) {
                return;
            }
            st.nav.push(NavEntry { screen, detail });
        }
        self.vms.list.drop_selection();
        if let Some((kind, uid)) = detail {
            self.vms.detail.drop_playlist_edit();
            self.load_detail(kind, &uid);
            self.detail_rows.set_specs(Vec::new());
        }
        if screen == Screen::Search {
            let q = ui.global::<SearchState>().get_query().to_string();
            self.vms.search.search(Some(&q));
        }
        let nav = ui.global::<Nav>();
        nav.set_direction(1);
        nav.set_can_go_back(true);
        nav.set_screen(screen);
        self.sync_detail(ui, false, dirty::DETAIL);
        self.pending.mark(dirty::DETAIL);
    }

    pub(crate) fn pop(&self, ui: &AppWindow) -> bool {
        let entry = {
            let mut st = self.st.borrow_mut();
            if st.nav.len() <= 1 {
                return false;
            }
            st.nav.pop();
            st.nav.last().cloned().unwrap()
        };
        self.vms.detail.drop_playlist_edit();
        self.vms.list.drop_selection();
        if let Some((kind, uid)) = entry.detail {
            self.load_detail(kind, &uid);
        }
        let nav = ui.global::<Nav>();
        nav.set_direction(-1);
        nav.set_can_go_back(self.st.borrow().nav.len() > 1);
        nav.set_screen(entry.screen);
        if entry.detail.is_some() {
            self.detail_rows.set_specs(Vec::new());
            self.sync_detail(ui, false, dirty::DETAIL);
        }
        true
    }

    pub(crate) fn back(&self) -> bool {
        let Some(ui) = self.ui.upgrade() else { return false };
        if ui.invoke_handle_back() {
            return true;
        }
        if self.vms.detail.drop_playlist_edit() {
            return true;
        }
        self.pop(&ui)
    }

    // --- search ---

    fn sync_search(&self, ui: &AppWindow, bits: u32) {
        let search = &self.vms.search;
        let active = search.playing(&self.vms.playback).music.zip(self.rt.library()).map(|(m, l)| m.uid(&l));
        if bits & dirty::SEARCH == 0 {
            // Playback only.
            self.search_rows.set_active(active);
            return;
        }
        let specs: Vec<Spec> = search.items().iter().map(|i| Spec::from_item(i, false)).collect();
        self.search_rows.set_specs(specs);
        self.search_rows.set_active(active);
        let filters = search.filters();
        let f = match filters.as_slice() {
            [CoreType::Songs] => SearchFilter::Songs,
            [CoreType::Albums] => SearchFilter::Albums,
            [CoreType::Artists] => SearchFilter::Artists,
            [CoreType::Genres] => SearchFilter::Genres,
            [CoreType::Playlists] => SearchFilter::Playlists,
            _ => SearchFilter::All,
        };
        ui.global::<SearchState>().set_filter(f);
    }

    // --- playback ---

    fn sync_playback(&self, ui: &AppWindow) {
        let pb = &self.vms.playback;
        let p = self.pending.clone();
        fill_playback(ui, pb, || Waiter::Flag(p.clone(), dirty::COVERS));
        ui.global::<Nav>().set_sheet_visible(pb.song().is_some());
        if pb.song().is_none() && ui.global::<Nav>().get_sheet_expansion() > 0.0 {
            ui.invoke_collapse_sheet();
        }
        let _ = pb.pager_command.consume();
        if let Some(panel) = pb.open_panel.consume() {
            match panel {
                OpenPanel::Main => ui.invoke_collapse_sheet(),
                OpenPanel::Playback => ui.invoke_expand_sheet(),
                OpenPanel::Queue => ui.invoke_expand_queue(),
            }
        }
        if let Some(d) = pb.playback_decision.consume() {
            let (kind, song) = match d {
                PlaybackDecision::PlayFromArtist(u) => (PickerKind::Artist, u),
                PlaybackDecision::PlayFromGenre(u) => (PickerKind::Genre, u),
            };
            let picker = PlaybackPickerViewModel::new(&self.rt, kind, &song);
            let p = self.pending.clone();
            let sub = picker.notifier().subscribe(move |_| p.mark(dirty::CHOICES));
            self.set_choice(Choice::Play(picker), sub);
            self.fill_choices(ui);
            ui.global::<Nav>().set_dialog(DialogKind::MusicChoices);
        }
        // Menu header cover arrived.
        if let Some(vm) = self.st.borrow().menu.as_ref()
            && let Some(r) = &vm.header.cover
            && let Some(img) = covers::covers().peek(r, covers::SMALL, vm.header.circular)
        {
            let ms = ui.global::<MenuState>();
            let mut item = ms.get_item();
            item.cover = img;
            ms.set_item(item);
        }
        self.st.borrow_mut().now_playing = pb.song().map(|s| s.music_uid());
    }

    pub(crate) fn sync_position(&self, ui: &AppWindow) {
        let ps = ui.global::<PlaybackState>();
        fill_position(&ps, &self.vms.playback);
    }

    // --- queue ---

    /// `full`: rebuild the rows even without update instructions (library reload, first sync).
    fn sync_queue(&self, ui: &AppWindow, full: bool) {
        let q = &self.vms.queue;
        let qs = ui.global::<QueueState>();
        let changed = q.instructions.consume().is_some();
        let index = q.index();
        // Index moves (every song change) keep the rows: only the highlight and dimming move.
        // A cleared session has no instructions but no index either.
        if full || changed || (index.is_none() && self.queue_rows.len() > 0) {
            let specs: Vec<Spec> = q
                .rows()
                .into_iter()
                .map(|r| Spec {
                    kind: RowKind::EditableSong,
                    ty: MusicType::Song,
                    uid: Some(r.song.uid),
                    title: r.song.title,
                    subtitle: r.song.artists,
                    number: 0,
                    extra: None,
                    cover: r.song.cover,
                    circular: false,
                })
                .collect();
            self.queue_rows.set_specs(specs);
        }
        // Played songs and the current one are greyed out (QueueAdapter: isFuture).
        self.queue_rows.set_dim_before(index.map(|i| i + 1));
        qs.set_current_index(index.map(|i| i as i32).unwrap_or(-1));
        // QueueFragment: bring the new current song into view.
        if let Some(i) = q.scroll_to.consume() {
            qs.set_scroll_index(i as i32);
            qs.set_scroll_serial(qs.get_scroll_serial().wrapping_add(1));
        }
    }

    // --- playlist dialogs ---

    fn sync_picker(&self, ui: &AppWindow) {
        let picker = &self.vms.picker;
        let pd = ui.global::<PlaylistDialogState>();
        let renaming = self.st.borrow().renaming;
        pd.set_name_valid(if renaming { picker.rename_can_confirm() } else { picker.new_can_confirm() });
        let nav = ui.global::<Nav>();
        let close = |kind: DialogKind| {
            if nav.get_dialog() == kind {
                nav.set_dialog(DialogKind::None);
            }
        };
        match self.st.borrow().choice {
            Some(Choice::AddToPlaylist) if picker.songs_to_add().is_none() => close(DialogKind::AddToPlaylist),
            Some(Choice::Artist(ref p)) if p.choices().is_empty() => close(DialogKind::MusicChoices),
            Some(Choice::Play(ref p)) if p.song().is_none() => close(DialogKind::MusicChoices),
            _ => {}
        }
        if nav.get_dialog() == DialogKind::AddToPlaylist || nav.get_dialog() == DialogKind::MusicChoices {
            self.fill_choices(ui);
        }
    }

    pub(crate) fn open_locations(&self, ui: &AppWindow) {
        self.st.borrow_mut().locations = Some(coverture_core::vm::dialogs::LocationsDialog::new(&self.rt));
        self.sync_locations(ui);
        ui.global::<Nav>().set_dialog(DialogKind::Locations);
    }
}

/// Menu action ids of the UI contract and their icons.
pub(crate) fn menu_action_info(a: coverture_core::vm::menu::MenuAction, icons: &Icons<'_>) -> (&'static str, Image) {
    use coverture_core::vm::menu::MenuAction::*;
    match a {
        Play => ("play", icons.get_play_24()),
        Shuffle => ("shuffle", icons.get_shuffle_off_24()),
        Detail => ("detail", icons.get_details_24()),
        PlayNext => ("play_next", icons.get_play_next_24()),
        QueueAdd => ("queue_add", icons.get_queue_add_24()),
        PlaylistAdd => ("playlist_add", icons.get_playlist_add_24()),
        ArtistDetails => ("artist_details", icons.get_artist_24()),
        AlbumDetails => ("album_details", icons.get_album_24()),
        Share => ("share", icons.get_share_24()),
        Rename => ("rename", icons.get_edit_24()),
        Import => ("import", icons.get_import_24()),
        Export => ("export", icons.get_save_24()),
        Delete => ("delete", icons.get_delete_24()),
    }
}

pub(crate) fn menu_action_from(s: &str) -> Option<coverture_core::vm::menu::MenuAction> {
    use coverture_core::vm::menu::MenuAction::*;
    Some(match s {
        "play" => Play,
        "shuffle" => Shuffle,
        "detail" => Detail,
        "play_next" => PlayNext,
        "queue_add" => QueueAdd,
        "playlist_add" => PlaylistAdd,
        "artist_details" => ArtistDetails,
        "album_details" => AlbumDetails,
        "share" => Share,
        "rename" => Rename,
        "import" => Import,
        "export" => Export,
        "delete" => Delete,
        _ => return None,
    })
}

fn argb_bytes(c: u32) -> [u8; 4] {
    [(c >> 16) as u8, (c >> 8) as u8, c as u8, (c >> 24) as u8]
}

// ---------------------------------------------------------------------------------------------
// Dynamic colour

/// The platform's Material You colours.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DynamicColors {
    pub light: Scheme,
    pub dark: Scheme,
    /// The black theme's surfaces (`Theme.Auxio.Black`), tinted by the wallpaper as well.
    pub black: BlackOverrides,
}

/// Material You schemes from the platform's tonal palettes: the `m3_sys_color_dynamic_*` mapping
/// of Material Components for Android 12 and 13. Later versions publish the roles themselves, see
/// [`DynamicColors::with_system_roles`].
///
/// `tone(palette, shade)`: palette 0..=2 = `system_accent1..3`, 3..=4 = `system_neutral1..2`;
/// shade one of 0, 10, 50, 100, ..., 900, 1000 (Android's `android.R.color.system_*` names), ARGB.
pub fn dynamic_colors(tone: impl Fn(usize, u32) -> u32) -> DynamicColors {
    let base = ACCENTS[support::DEFAULT_ACCENT];
    let (a1, a2, a3, n1, n2) = (|s| tone(0, s), |s| tone(1, s), |s| tone(2, s), |s| tone(3, s), |s| tone(4, s));
    // A neutral-variant colour of any lightness, between the two nearest published shades.
    let nv = |lightness: f32| -> u32 {
        const SHADES: [(f32, u32); 13] = [
            (100.0, 0),
            (99.0, 10),
            (95.0, 50),
            (90.0, 100),
            (80.0, 200),
            (70.0, 300),
            (60.0, 400),
            (50.0, 500),
            (40.0, 600),
            (30.0, 700),
            (20.0, 800),
            (10.0, 900),
            (0.0, 1000),
        ];
        let i = SHADES.iter().position(|(l, _)| *l <= lightness).unwrap_or(SHADES.len() - 1).max(1);
        let ((light, a), (dark, b)) = (SHADES[i - 1], SHADES[i]);
        mix(n2(a), n2(b), (light - lightness) / (light - dark))
    };
    let light = Scheme {
        primary: a1(600),
        on_primary: a1(0),
        primary_container: a1(100),
        on_primary_container: a1(900),
        secondary: a2(600),
        on_secondary: a2(0),
        secondary_container: a2(100),
        on_secondary_container: a2(900),
        tertiary: a3(600),
        on_tertiary: a3(0),
        tertiary_container: a3(100),
        on_tertiary_container: a3(900),
        background: nv(98.0),
        surface: nv(98.0),
        surface_dim: nv(87.0),
        surface_bright: nv(98.0),
        surface_container_lowest: nv(100.0),
        surface_container_low: nv(96.0),
        surface_container: nv(94.0),
        surface_container_high: nv(92.0),
        surface_container_highest: nv(90.0),
        on_background: n1(900),
        on_surface: n1(900),
        surface_variant: n2(100),
        on_surface_variant: n2(700),
        outline: n2(500),
        outline_variant: n2(200),
        inverse_surface: n1(800),
        inverse_on_surface: n1(50),
        inverse_primary: a1(200),
        primary_fixed: a1(100),
        on_primary_fixed: a1(900),
        primary_fixed_dim: a1(200),
        on_primary_fixed_variant: a1(700),
        secondary_fixed: a2(100),
        on_secondary_fixed: a2(900),
        secondary_fixed_dim: a2(200),
        on_secondary_fixed_variant: a2(700),
        tertiary_fixed: a3(100),
        on_tertiary_fixed: a3(900),
        tertiary_fixed_dim: a3(200),
        on_tertiary_fixed_variant: a3(700),
        ..base.light
    };
    let dark = Scheme {
        primary: a1(200),
        on_primary: a1(800),
        primary_container: a1(700),
        on_primary_container: a1(100),
        secondary: a2(200),
        on_secondary: a2(800),
        secondary_container: a2(700),
        on_secondary_container: a2(100),
        tertiary: a3(200),
        on_tertiary: a3(800),
        tertiary_container: a3(700),
        on_tertiary_container: a3(100),
        background: nv(6.0),
        surface: nv(6.0),
        surface_dim: nv(6.0),
        surface_bright: nv(24.0),
        surface_container_lowest: nv(4.0),
        surface_container_low: nv(10.0),
        surface_container: nv(12.0),
        surface_container_high: nv(17.0),
        surface_container_highest: nv(22.0),
        on_background: n1(100),
        on_surface: n1(100),
        surface_variant: n2(700),
        on_surface_variant: n2(200),
        outline: n2(400),
        outline_variant: n2(700),
        inverse_surface: n1(100),
        inverse_on_surface: n1(800),
        inverse_primary: a1(600),
        primary_fixed: a1(100),
        on_primary_fixed: a1(900),
        primary_fixed_dim: a1(200),
        on_primary_fixed_variant: a1(700),
        secondary_fixed: a2(100),
        on_secondary_fixed: a2(900),
        secondary_fixed_dim: a2(200),
        on_secondary_fixed_variant: a2(700),
        tertiary_fixed: a3(100),
        on_tertiary_fixed: a3(900),
        tertiary_fixed_dim: a3(200),
        on_tertiary_fixed_variant: a3(700),
        ..base.dark
    };
    let black = BlackOverrides {
        surface: 0xFF00_0000,
        surface_dim: nv(4.0),
        surface_bright: nv(12.0),
        surface_container_lowest: nv(0.0),
        surface_container_low: nv(4.0),
        surface_container: nv(6.0),
        surface_container_high: nv(10.0),
        surface_container_highest: nv(12.0),
    };
    DynamicColors { light, dark, black }
}

/// `a` blended towards `b`, per channel.
fn mix(a: u32, b: u32, t: f32) -> u32 {
    let channel = |shift: u32| -> u32 {
        let of = |c: u32| ((c >> shift) & 0xFF) as f32;
        ((of(a) * (1.0 - t) + of(b) * t).round() as u32) << shift
    };
    0xFF00_0000 | channel(16) | channel(8) | channel(0)
}

impl DynamicColors {
    /// Use the role colours the system publishes since Android 14, which Material Components uses
    /// there instead of the palettes: they can differ from any shade of them.
    ///
    /// `role(name)` is the colour `android.R.color.system_<name>`.
    pub fn with_system_roles<E>(mut self, mut role: impl FnMut(&str) -> Result<u32, E>) -> Result<Self, E> {
        for (scheme, mode, inverse) in [(&mut self.light, "light", "dark"), (&mut self.dark, "dark", "light")] {
            macro_rules! roles {
                ($($name:ident),* $(,)?) => { $(scheme.$name = role(&format!("{}_{mode}", stringify!($name)))?;)* };
            }
            roles!(
                primary, on_primary, primary_container, on_primary_container,
                secondary, on_secondary, secondary_container, on_secondary_container,
                tertiary, on_tertiary, tertiary_container, on_tertiary_container,
                error, on_error, error_container, on_error_container,
                background, on_background, surface, on_surface, surface_variant, on_surface_variant,
                outline, outline_variant, surface_dim, surface_bright,
                surface_container_lowest, surface_container_low, surface_container,
                surface_container_high, surface_container_highest,
            );
            scheme.inverse_surface = role(&format!("surface_{inverse}"))?;
            scheme.inverse_on_surface = role(&format!("on_surface_{inverse}"))?;
            scheme.inverse_primary = role(&format!("primary_{inverse}"))?;
        }
        Ok(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dynamic_colors_follow_the_system() {
        // Neutral-variant greys as light as their shade says (the others don't matter here).
        let grey = |shade: u32| (1000 - shade) * 255 / 1000 * 0x01_0101;
        let palettes = dynamic_colors(|_, shade| 0xFF00_0000 | grey(shade));
        assert_eq!(palettes.light.surface_container_lowest, 0xFFFF_FFFF);
        assert_eq!(palettes.dark.surface_container_low, 0xFF00_0000 | grey(900));
        assert!(palettes.dark.surface_container < palettes.dark.surface_container_high);
        assert_eq!(palettes.black.surface_container_high, 0xFF00_0000 | grey(900));

        // Since Android 14 the published roles win; the black theme keeps its own surfaces.
        let mut asked = Vec::new();
        let roles = palettes.with_system_roles(|name| {
            asked.push(name.to_owned());
            Ok::<u32, ()>(if name == "primary_dark" { 1 } else { 2 })
        });
        let roles = roles.unwrap();
        assert_eq!((roles.dark.primary, roles.light.inverse_primary, roles.light.primary), (1, 1, 2));
        assert_eq!(roles.black, palettes.black);
        assert!(asked.iter().any(|n| n == "on_secondary_container_light"));
        assert!(palettes.with_system_roles(|_| Err::<u32, ()>(())).is_err());
    }
}
