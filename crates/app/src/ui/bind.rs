//! UI callbacks → view model calls.

use std::rc::Rc;

use coverture_core::model::{Accent, MusicType as CoreType, Tab};
use coverture_core::sort::{Direction, Sort, SortMode};
use coverture_core::vm::about::{AboutViewModel, Pref, PrefKind, PrefScreen, links, screen};
use coverture_core::vm::detail::DetailKind;
use coverture_core::vm::dialogs::{LocationList, PreAmpDialog, SeparatorsDialog, TabsDialog};
use coverture_core::vm::home::SpeedDialAction;
use coverture_core::vm::list::{Menu, MenuTarget};
use coverture_core::vm::menu::{MenuContext, MenuRes};
use coverture_core::vm::{MenuViewModel, play_in_list_with};
use musikr::Uid;
use musikr::playlist::m3u::ExportConfig;
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};

use super::sync::{core_type, menu_action_from, type_index};
use super::{Binding, Choice, SortTarget, dirty};
use crate::*;

/// `move |args| if let Some(b) = weak.upgrade() { body }`.
macro_rules! on {
    ($b:ident, |$this:ident $(, $a:ident)*| $body:expr) => {{
        let w = Rc::downgrade($b);
        move |$($a),*| {
            if let Some($this) = w.upgrade() {
                $body
            }
        }
    }};
}

fn find_pref(key: &str) -> Option<&'static Pref> {
    [PrefScreen::Root, PrefScreen::Ui, PrefScreen::Personalize, PrefScreen::Music, PrefScreen::Audio]
        .into_iter()
        .flat_map(|s| screen(s).iter())
        .flat_map(|c| c.prefs.iter())
        .find(|p| p.key == key)
}

fn list_type(l: ListId) -> Option<CoreType> {
    Some(match l {
        ListId::HomeSongs => CoreType::Songs,
        ListId::HomeAlbums => CoreType::Albums,
        ListId::HomeArtists => CoreType::Artists,
        ListId::HomeGenres => CoreType::Genres,
        ListId::HomePlaylists => CoreType::Playlists,
        _ => return None,
    })
}

impl Binding {
    /// The cover swiper settled on the previous (-1) / next (1) song.
    fn swipe_queue(&self, delta: isize) {
        if let Some(i) = self.vms.queue.index().and_then(|i| i.checked_add_signed(delta)) {
            self.vms.queue.goto(i);
        }
    }

    fn list_uid(&self, l: ListId, id: i32) -> Option<Uid> {
        let model = match l {
            ListId::Detail => &self.detail_rows,
            ListId::Search => &self.search_rows,
            ListId::Queue => &self.queue_rows,
            ListId::Picker => &self.choice_rows,
            other => &self.home_rows[type_index(list_type(other)?)],
        };
        model.uid_of_id(id)
    }

    fn detail_kind(&self) -> Option<DetailKind> {
        self.st.borrow().nav.last().and_then(|e| e.detail).map(|(k, _)| k)
    }

    fn close_dialog(&self) {
        if let Some(ui) = self.ui.upgrade() {
            ui.global::<Nav>().set_dialog(DialogKind::None);
        }
        self.dismiss();
    }

    /// A dialog was dismissed (scrim, cancel, back): drop its pending state.
    fn dismiss(&self) {
        let mut st = self.st.borrow_mut();
        st.menu = None;
        st.choice = None;
        st.choice_sub = None;
        st.sort = None;
        st.song_detail = false;
        st.locations = None;
        drop(st);
        let _ = self.vms.list.menu.consume();
    }

    fn open_sort(&self, ui: &AppWindow, target: SortTarget) {
        let state = match target {
            SortTarget::Home(_) => self.vms.home.sort_dialog(),
            SortTarget::Detail(k) => self.vms.detail.sort_dialog(k),
        };
        let ss = ui.global::<SortState>();
        let modes: Vec<SortOption> =
            state.choices.iter().map(|m| SortOption { key: m.label_key().into(), id: m.int_code() }).collect();
        ss.set_modes(ModelRc::new(VecModel::from(modes)));
        ss.set_selected_mode(state.mode.map(|m| m.int_code()).unwrap_or(-1));
        ss.set_direction(match state.direction {
            Direction::Ascending => 0,
            Direction::Descending => 1,
        });
        self.st.borrow_mut().sort = Some((target, state));
        ui.global::<Nav>().set_dialog(DialogKind::Sort);
    }

    fn apply_sort(&self, mode: i32, direction: i32) {
        let Some((target, _)) = self.st.borrow_mut().sort.take() else { return };
        let Some(mode) = SortMode::from_int_code(mode) else { return };
        let sort = Sort::new(mode, if direction == 1 { Direction::Descending } else { Direction::Ascending });
        match target {
            SortTarget::Home(kind) => self.vms.home.apply_sort(kind, sort),
            SortTarget::Detail(kind) => self.vms.detail.apply_sort(kind, sort),
        }
    }

    fn locations_list(&self, filtered: bool) -> LocationList {
        let fp = self.st.borrow().locations.as_ref().is_none_or(|l| l.is_file_picker());
        match (filtered, fp) {
            (false, _) => LocationList::Include,
            (true, true) => LocationList::Exclude,
            (true, false) => LocationList::Filter,
        }
    }

    fn ensure_locations(&self) -> coverture_core::vm::dialogs::LocationsDialog {
        let mut st = self.st.borrow_mut();
        st.locations.get_or_insert_with(|| coverture_core::vm::dialogs::LocationsDialog::new(&self.rt)).clone()
    }

    fn refresh_locations(&self) {
        if let Some(ui) = self.ui.upgrade() {
            self.sync_locations(&ui);
        }
    }

    /// Wire every callback of the contract.
    pub(crate) fn install(self: &Rc<Self>, ui: &AppWindow) {
        let b = self;

        ui.on_system_dark_changed(on!(b, |this, dark| {
            let mut st = this.st.borrow_mut();
            if st.system_dark_override.is_none() {
                st.theme.system_dark = dark;
                drop(st);
                this.pending.mark(dirty::THEME);
            }
        }));

        // --- Nav
        let nav = ui.global::<Nav>();
        nav.on_back(on!(b, |this| {
            this.back();
        }));
        nav.on_navigate(on!(b, |this, screen| {
            if let Some(ui) = this.ui.upgrade() {
                this.push(&ui, screen, None);
            }
        }));
        nav.on_show_item(|_, _| {});
        nav.on_dismiss_dialog(on!(b, |this| this.dismiss()));

        // --- Snackbar
        ui.global::<Snackbar>().on_action(|| {});

        // --- Home
        let hs = ui.global::<HomeState>();
        hs.on_tab_selected(on!(b, |this, i| this.vms.home.synchronize_tab_position(i.max(0) as usize)));
        hs.on_item_clicked(on!(b, |this, l, id| {
            if let Some(uid) = this.list_uid(l, id) {
                this.vms.home_click(&uid);
            }
        }));
        hs.on_item_long_pressed(on!(b, |this, l, id| {
            if let Some(uid) = this.list_uid(l, id) {
                this.vms.list.select(&uid);
            }
        }));
        hs.on_item_menu(on!(b, |this, l, id| {
            if let Some(uid) = this.list_uid(l, id) {
                this.vms.home_menu(&uid, MenuContext::Home);
            }
        }));
        hs.on_shuffle_all(on!(b, |this| this.vms.playback.shuffle_all()));
        hs.on_new_playlist(on!(b, |this| this.vms.speed_dial(SpeedDialAction::NewPlaylist)));
        hs.on_import_playlist(on!(b, |this| this.vms.speed_dial(SpeedDialAction::ImportPlaylist)));
        hs.on_search(on!(b, |this| {
            if let Some(ui) = this.ui.upgrade() {
                this.push(&ui, Screen::Search, None);
            }
        }));
        hs.on_sort(on!(b, |this| {
            if let Some(ui) = this.ui.upgrade() {
                let kind = this.vms.home.current_tab();
                this.open_sort(&ui, SortTarget::Home(kind));
            }
        }));
        hs.on_open_settings(on!(b, |this| this.vms.home.show(coverture_core::vm::home::Outer::Settings)));
        hs.on_open_about(on!(b, |this| this.vms.home.show(coverture_core::vm::home::Outer::About)));
        hs.on_set_locations(on!(b, |this| this.vms.empty_action(coverture_core::vm::home::EmptyAction::ChooseLocations)));
        hs.on_show_error_details(on!(b, |this| {
            if let Some(ui) = this.ui.upgrade()
                && this.st.borrow().error.is_some()
            {
                ui.global::<Nav>().set_dialog(DialogKind::ErrorDetails);
            }
        }));
        let w = Rc::downgrade(b);
        hs.on_popup_text(move |l, i| -> SharedString {
            let Some(this) = w.upgrade() else { return "".into() };
            list_type(l).and_then(|k| this.vms.home.popup(k, i.max(0) as usize)).unwrap_or_default().into()
        });

        // --- Selection
        let sel = ui.global::<Selection>();
        sel.on_clear(on!(b, |this| {
            this.vms.list.drop_selection();
        }));
        sel.on_play_next(on!(b, |this| this.vms.selection_play_next()));
        sel.on_add_to_playlist(on!(b, |this| this.vms.selection_add_to_playlist()));
        sel.on_action(on!(b, |this, action| {
            if action == "menu" {
                return this.vms.selection_menu();
            }
            let Some(a) = menu_action_from(&action) else { return };
            let songs = this.vms.list.peek_selection();
            let menu = Menu { res: MenuRes::Selection, target: MenuTarget::Selection(songs) };
            if let Some(vm) = MenuViewModel::new(this.vms.clone(), menu) {
                vm.click(a);
                this.vms.list.drop_selection();
            }
        }));

        // --- Detail
        let ds = ui.global::<DetailState>();
        ds.on_play(on!(b, |this| {
            if let Some(k) = this.detail_kind() {
                this.vms.detail_play(k, false);
            }
        }));
        ds.on_shuffle(on!(b, |this| {
            if let Some(k) = this.detail_kind() {
                this.vms.detail_play(k, true);
            }
        }));
        ds.on_subhead_clicked(on!(b, |this| {
            if this.detail_kind() == Some(DetailKind::Album) {
                this.vms.detail_album_artists();
            }
        }));
        ds.on_item_clicked(on!(b, |this, id| {
            if let (Some(k), Some(uid)) = (this.detail_kind(), this.detail_rows.uid_of_id(id)) {
                this.vms.detail_click(k, &uid);
            }
        }));
        ds.on_item_long_pressed(on!(b, |this, id| {
            if let Some(uid) = this.detail_rows.uid_of_id(id) {
                this.vms.list.select(&uid);
            }
        }));
        ds.on_item_menu(on!(b, |this, id| {
            if let (Some(k), Some(uid)) = (this.detail_kind(), this.detail_rows.uid_of_id(id)) {
                this.vms.detail_menu(k, &uid);
            }
        }));
        ds.on_header_sort(on!(b, |this, _id| {
            if let (Some(ui), Some(k)) = (this.ui.upgrade(), this.detail_kind()) {
                this.open_sort(&ui, SortTarget::Detail(k));
            }
        }));
        ds.on_header_edit(on!(b, |this| this.vms.detail.start_playlist_edit()));
        ds.on_menu_action(on!(b, |this, action| {
            let Some(k) = this.detail_kind() else { return };
            if action == "menu" {
                return this.vms.detail_parent_menu(k);
            }
            // A toolbar shortcut: run the parent menu's action directly.
            let Some(a) = menu_action_from(&action) else { return };
            this.vms.detail_parent_menu(k);
            if let Some(menu) = this.vms.list.menu.consume()
                && let Some(vm) = MenuViewModel::new(this.vms.clone(), menu)
            {
                vm.click(a);
            }
        }));
        ds.on_save_edit(on!(b, |this| this.vms.detail.save_playlist_edit()));
        ds.on_cancel_edit(on!(b, |this| {
            this.vms.detail.drop_playlist_edit();
        }));
        ds.on_move_row(on!(b, |this, from, to| {
            // The core moves between adjacent positions (ItemTouchHelper steps).
            let (from, to) = (from.max(0) as usize, to.max(0) as usize);
            if from < to {
                for i in from..to {
                    this.vms.detail.move_playlist_songs(i + 1, i);
                }
            } else {
                for i in (to..from).rev() {
                    this.vms.detail.move_playlist_songs(i, i + 1);
                }
            }
        }));
        ds.on_remove_row(on!(b, |this, i| this.vms.detail.remove_playlist_song(i.max(0) as usize)));
        ds.on_popup_text(|_| SharedString::default());

        // --- Search
        let ss = ui.global::<SearchState>();
        ss.on_query_changed(on!(b, |this, q| this.vms.search.search(Some(&q))));
        ss.on_filter_changed(on!(b, |this, f| {
            let filters: &[CoreType] = match f {
                SearchFilter::All => &[],
                SearchFilter::Songs => &[CoreType::Songs],
                SearchFilter::Albums => &[CoreType::Albums],
                SearchFilter::Artists => &[CoreType::Artists],
                SearchFilter::Genres => &[CoreType::Genres],
                SearchFilter::Playlists => &[CoreType::Playlists],
            };
            this.vms.search.update_filters(filters);
        }));
        ss.on_item_clicked(on!(b, |this, id| {
            if let Some(uid) = this.search_rows.uid_of_id(id) {
                this.vms.home_click(&uid);
            }
        }));
        ss.on_item_long_pressed(on!(b, |this, id| {
            if let Some(uid) = this.search_rows.uid_of_id(id) {
                this.vms.list.select(&uid);
            }
        }));
        ss.on_item_menu(on!(b, |this, id| {
            if let Some(uid) = this.search_rows.uid_of_id(id) {
                this.vms.home_menu(&uid, MenuContext::Search);
            }
        }));

        // --- Playback
        let ps = ui.global::<PlaybackState>();
        ps.on_play_pause(on!(b, |this| this.vms.playback.toggle_playing()));
        ps.on_next(on!(b, |this| this.vms.playback.next()));
        ps.on_prev(on!(b, |this| this.vms.playback.prev()));
        // The cover pager goes to the neighbouring queue item (`queueModel.goto(position)`),
        // unlike the previous button, which rewinds the song once it played for a while.
        ps.on_swipe_next(on!(b, |this| this.swipe_queue(1)));
        ps.on_swipe_prev(on!(b, |this| this.swipe_queue(-1)));
        ps.on_toggle_repeat(on!(b, |this| this.vms.playback.toggle_repeat_mode()));
        ps.on_toggle_shuffle(on!(b, |this| this.vms.playback.toggle_shuffled()));
        ps.on_seek(on!(b, |this, ds| {
            this.vms.playback.seek_to(ds.max(0) as i64);
            if let Some(ui) = this.ui.upgrade() {
                this.sync_position(&ui);
            }
        }));
        ps.on_position_tick(on!(b, |this| {
            if let Some(ui) = this.ui.upgrade() {
                this.sync_position(&ui);
            }
        }));
        ps.on_format_ds(|ds| coverture_core::format::duration_ds(ds as i64, true).into());
        ps.on_step(on!(b, |this, secs| {
            if secs < 0 {
                this.vms.playback.step_backwards();
            } else {
                this.vms.playback.step_forward();
            }
        }));
        ps.on_open_equalizer(on!(b, |this| this.vms.playback.open_equalizer()));
        ps.on_open_menu(on!(b, |this| {
            if let Some(song) = this.vms.playback.song() {
                let target = MenuTarget::Song { uid: song.music_uid(), play_with: play_in_list_with(this.rt.settings()) };
                this.vms.list.open_menu(Menu { res: MenuRes::PlaybackSong, target });
            }
        }));
        ps.on_show_artist(on!(b, |this| {
            if let Some(song) = this.vms.playback.song() {
                this.vms.detail.show_song_artist(&song.music_uid());
            }
        }));
        ps.on_show_album(on!(b, |this| {
            if let Some(song) = this.vms.playback.song() {
                this.vms.detail.show_song_album(&song.music_uid());
            }
        }));

        // --- Queue
        let qs = ui.global::<QueueState>();
        qs.on_item_clicked(on!(b, |this, i| this.vms.queue.goto(i.max(0) as usize)));
        qs.on_move_row(on!(b, |this, from, to| {
            // Like ItemTouchHelper, the core moves one step at a time (its ExoPlayer-style move
            // swaps the two positions).
            let (from, to) = (from.max(0) as usize, to.max(0) as usize);
            if from < to {
                for i in from..to {
                    this.vms.queue.move_item(i, i + 1);
                }
            } else {
                for i in (to..from).rev() {
                    this.vms.queue.move_item(i + 1, i);
                }
            }
        }));
        qs.on_remove_row(on!(b, |this, i| this.vms.queue.remove(i.max(0) as usize)));

        // --- Menu & sort sheets
        ui.global::<MenuState>().on_action(on!(b, |this, action| {
            let vm = this.st.borrow_mut().menu.take();
            if let (Some(vm), Some(a)) = (vm, menu_action_from(&action)) {
                vm.click(a);
            }
        }));
        ui.global::<SortState>().on_apply(on!(b, |this, mode, dir| this.apply_sort(mode, dir)));

        // --- Playlist dialogs & pickers
        let pd = ui.global::<PlaylistDialogState>();
        pd.on_name_edited(on!(b, |this, name| {
            this.vms.picker.update_chosen_name(Some(&name));
        }));
        pd.on_confirm_name(on!(b, |this, name| {
            let picker = &this.vms.picker;
            picker.update_chosen_name(Some(&name));
            let renaming = this.st.borrow().renaming;
            let done = if renaming { picker.confirm_rename(&this.vms.music) } else { picker.confirm_new(&this.vms.music) };
            if done {
                this.close_dialog();
            }
        }));
        pd.on_confirm_delete(on!(b, |this| {
            this.vms.picker.confirm_delete(&this.vms.music);
            this.close_dialog();
        }));
        pd.on_confirm_export(on!(b, |this, style, windows| {
            this.vms.picker.set_export_config(ExportConfig { absolute: style == 1, windows_paths: windows });
            this.close_dialog();
            this.vms.picker.confirm_export(&this.vms.music);
        }));
        pd.on_choose(on!(b, |this, id| {
            let Some(uid) = this.choice_rows.uid_of_id(id) else { return };
            let choice = this.st.borrow_mut().choice.take();
            this.close_dialog();
            match choice {
                Some(Choice::AddToPlaylist) => this.vms.picker.choose(&this.vms.music, &uid),
                Some(Choice::Artist(p)) => p.choose(&this.vms.detail, &uid),
                Some(Choice::Play(p)) => p.choose(&this.vms.playback, &uid),
                None => {}
            }
        }));
        pd.on_new_playlist(on!(b, |this| {
            this.close_dialog();
            this.vms.picker.new_playlist_from_add(&this.vms.music);
        }));

        // --- Message & error dialogs
        ui.global::<MessageState>().on_confirm(on!(b, |this| this.close_dialog()));
        let es = ui.global::<ErrorState>();
        es.on_copy(on!(b, |this| {
            if let Some(e) = this.st.borrow().error.clone() {
                e.copy(&**this.rt.platform());
            }
        }));
        es.on_report(on!(b, |this| {
            if let Some(e) = this.st.borrow().error.clone() {
                e.report(&**this.rt.platform());
            }
        }));
        es.on_retry(on!(b, |this| {
            if let Some(e) = this.st.borrow().error.clone() {
                e.retry(&this.rt);
            }
            this.close_dialog();
        }));

        // --- Settings
        let set = ui.global::<SettingsState>();
        set.on_int_changed(on!(b, |this, key, index| this.int_changed(&key, index)));
        set.on_bool_changed(on!(b, |this, key, value| this.bool_changed(&key, value)));
        set.on_float_changed(on!(b, |this, key, value| {
            let s = this.rt.settings();
            let mut d = PreAmpDialog::load(s);
            match key.as_str() {
                "auxio_pre_amp_with" => d.with = PreAmpDialog::snap(value),
                "auxio_pre_amp_without" => d.without = PreAmpDialog::snap(value),
                _ => return,
            }
            d.save(s);
        }));
        set.on_preference_clicked(on!(b, |this, key| {
            let Some(ui) = this.ui.upgrade() else { return };
            match key.as_str() {
                "auxio_music_dirs" => this.open_locations(&ui),
                "auxio_accent2" | "auxio_home_tabs" | "auxio_separators" | "auxio_pre_amp" => this.sync_settings(&ui),
                k => {
                    if let Some(p) = find_pref(k) {
                        this.settings.click(p);
                    }
                }
            }
        }));
        set.on_tabs_changed(on!(b, |this, tabs| {
            let tabs: Vec<Tab> = tabs.iter().map(|t| Tab { kind: core_type(t.kind), visible: t.visible }).collect();
            TabsDialog { tabs }.save(this.rt.settings());
        }));
        set.on_separators_changed(on!(b, |this, seps| {
            let mut d = SeparatorsDialog::load(this.rt.settings());
            for (i, v) in seps.iter().enumerate().take(5) {
                d.checked[i] = v;
            }
            d.save(this.rt.settings());
        }));
        set.on_add_location(on!(b, |this, filtered| {
            let which = this.locations_list(filtered);
            let p = this.pending.clone();
            this.ensure_locations().pick(which, move || p.mark(dirty::SETTINGS));
        }));
        set.on_remove_location(on!(b, |this, filtered, i| {
            let which = this.locations_list(filtered);
            this.ensure_locations().remove(which, i.max(0) as usize);
            this.refresh_locations();
        }));
        set.on_grant_storage(on!(b, |this| {
            let p = this.pending.clone();
            this.ensure_locations().request_permission(move || p.mark(dirty::SETTINGS));
        }));
        set.on_list_chosen(|_| {});
        set.on_locations_saved(on!(b, |this| {
            if let Some(l) = this.st.borrow_mut().locations.take() {
                l.save();
            }
        }));
        set.on_locations_mode_changed(on!(b, |this, mode| {
            if let Some(l) = this.st.borrow().locations.clone() {
                l.set_file_picker(mode == 0);
            }
            this.refresh_locations();
        }));

        // --- About
        ui.global::<AboutState>().on_open_link(on!(b, |this, id| {
            let url = match id.as_str() {
                "code" => links::SOURCE,
                "wiki" => links::WIKI,
                "licenses" => links::LICENSES,
                "profile" => links::PROFILE,
                "donate" => links::DONATE,
                "github" => links::FEEDBACK,
                _ => return,
            };
            AboutViewModel::new(&this.st.borrow().version, None).open(&this.rt, url);
        }));
    }

    fn int_changed(&self, key: &str, index: i32) {
        match key {
            "auxio_accent2" => {
                let accent = Accent::from_index(index, self.rt.settings().sdk());
                self.rt.settings().set_accent(accent);
            }
            "auxio_locations_mode" => {
                if let Some(l) = self.st.borrow().locations.clone() {
                    l.set_file_picker(index == 0);
                }
            }
            "auxio_filter_mode" => {
                if let Some(l) = self.st.borrow().locations.clone() {
                    l.set_include_mode(index == 0);
                }
            }
            key => {
                let Some(p) = find_pref(key) else { return log::warn!("unknown int setting {key}") };
                if let PrefKind::IntList { entries, .. } = p.kind
                    && let Some((_, v)) = entries.get(index.max(0) as usize)
                {
                    self.settings.set_int(p, *v);
                }
            }
        }
    }

    fn bool_changed(&self, key: &str, value: bool) {
        let loc = || self.st.borrow().locations.clone();
        match key {
            "auxio_with_hidden" => {
                if let Some(l) = loc() {
                    l.set_with_hidden(value)
                }
            }
            "auxio_exclude_non_music" => {
                if let Some(l) = loc() {
                    l.set_exclude_non_music(value)
                }
            }
            "auxio_saf_multithread" => {
                if let Some(l) = loc() {
                    l.set_multithread(value)
                }
            }
            key => match find_pref(key) {
                Some(p) if matches!(p.kind, PrefKind::Switch { .. }) => {
                    self.settings.set_bool(p, value);
                }
                _ => self.rt.settings().prefs().put(key, coverture_core::settings::Value::Bool(value)),
            },
        }
        // Switches with side effects (lockscreen access) may revert.
        self.pending.mark(dirty::SETTINGS);
    }
}
