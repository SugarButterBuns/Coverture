//! `HomeViewModel` + `HomeGenerator` + the home screen logic of `HomeFragment`, the five list
//! fragments and the FABs of `MainFragment`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use musikr::{Library, Uid};

use super::list::{Menu, MenuTarget};
use super::menu::{MenuContext, menu_for};
use super::{Instructions, PlayingIndicator, Row, Show, ViewModels, play_in_list_with};
use crate::model::{MusicType, Tab};
use crate::model::Music;
use crate::music::{IndexingState, MusicEvent};
use crate::player::ParentRef;
use crate::runtime::{AppEvent, AppRuntime};
use crate::settings::{ListSortKey, SettingChange};
use crate::sort::{Sort, SortDialogState};
use crate::text::Text;
use crate::util::{Event, Notifier, Subscription};

/// Screens outside the main navigation (`Outer`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outer {
    /// Settings.
    Settings,
    /// About.
    About,
}

/// Which floating action button shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fab {
    /// None.
    Hidden,
    /// Shuffle all.
    Shuffle,
    /// The new playlist speed dial (`lbl_empty_playlist` / `lbl_imported_playlist`).
    NewPlaylist,
}

/// Speed dial actions (`new_playlist_actions.xml`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpeedDialAction {
    /// `action_import_playlist` ("Imported playlist").
    ImportPlaylist,
    /// `action_new_playlist` ("Empty playlist").
    NewPlaylist,
}

/// What the empty-list placeholder's button does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EmptyAction {
    /// "Music folders" (`set_locations`): open the locations dialog.
    ChooseLocations,
    /// "New playlist" (`lbl_new_playlist`).
    NewPlaylist,
}

/// The no-music placeholder of a tab (`updateNoMusicIndicator`).
#[derive(Clone, Debug, PartialEq)]
pub struct EmptyState {
    /// Whether the list itself is hidden.
    pub list_hidden: bool,
    /// Whether the placeholder is shown.
    pub visible: bool,
    /// The message (`lng_empty_*`).
    pub message: Text,
    /// The button, if shown.
    pub action: Option<(Text, EmptyAction)>,
}

/// The indexing indicator at the bottom of the home screen.
#[derive(Clone, Debug, PartialEq)]
pub enum IndexerIndicator {
    /// Hidden.
    Hidden,
    /// Indeterminate progress.
    Indeterminate,
    /// Determinate progress.
    Progress {
        /// Loaded songs.
        loaded: usize,
        /// Explored songs.
        explored: usize,
    },
    /// An error icon; clicking opens the error details dialog.
    Error(crate::music::IndexError),
}

struct State {
    library: Option<Library>,
    tabs: Vec<MusicType>,
    current: MusicType,
    lists: HashMap<MusicType, Vec<Music>>,
    fast_scrolling: bool,
}

/// The home view model.
#[derive(Clone)]
pub struct HomeViewModel {
    rt: AppRuntime,
    state: Arc<Mutex<State>>,
    notifier: Notifier,
    /// Per-tab list update instructions.
    pub instructions: Arc<Mutex<HashMap<MusicType, Instructions>>>,
    /// Tabs changed: rebuild the pager at position 0 (`recreateTabs`).
    pub recreate_tabs: Arc<Event<()>>,
    /// Open settings / about (`showOuter`).
    pub show_outer: Arc<Event<Outer>>,
    /// Open the locations dialog (`chooseMusicLocations`).
    pub choose_music_locations: Arc<Event<()>>,
    _sub: Arc<Subscription>,
}

fn visible_tabs(tabs: &[Tab]) -> Vec<MusicType> {
    tabs.iter().filter(|t| t.visible).map(|t| t.kind).collect()
}

impl HomeViewModel {
    /// Create it.
    pub fn new(rt: &AppRuntime) -> Self {
        let mut tabs = visible_tabs(&rt.settings().home_tabs());
        if tabs.is_empty() {
            tabs = MusicType::ALL.to_vec();
        }
        let state = State {
            library: None,
            current: tabs[0],
            tabs,
            lists: HashMap::new(),
            fast_scrolling: false,
        };
        let vm = HomeViewModel {
            rt: rt.clone(),
            state: Arc::new(Mutex::new(state)),
            notifier: Notifier::new(),
            instructions: Arc::new(Mutex::new(HashMap::new())),
            recreate_tabs: Arc::new(Event::default()),
            show_outer: Arc::new(Event::default()),
            choose_music_locations: Arc::new(Event::default()),
            _sub: Arc::new(Subscription::none()),
        };
        for kind in MusicType::ALL {
            vm.invalidate(kind, Instructions::Diff, false);
        }
        let this = vm.clone();
        let sub = rt.subscribe(move |e| this.on_event(e));
        HomeViewModel { _sub: Arc::new(sub), ..vm }
    }

    fn on_event(&self, e: &AppEvent) {
        match e {
            AppEvent::Music(MusicEvent::LibraryChanged(c)) => {
                if c.device {
                    for k in [MusicType::Songs, MusicType::Albums, MusicType::Artists, MusicType::Genres] {
                        self.invalidate(k, Instructions::Diff, false);
                    }
                }
                if c.user {
                    self.invalidate(MusicType::Playlists, Instructions::Diff, false);
                }
                self.notifier.notify();
            }
            AppEvent::Music(MusicEvent::IndexingChanged(_)) => self.notifier.notify(),
            AppEvent::Setting { change, .. } => match change {
                SettingChange::HomeTabs => {
                    let mut tabs = visible_tabs(&self.rt.settings().home_tabs());
                    if tabs.is_empty() {
                        tabs = MusicType::ALL.to_vec();
                    }
                    {
                        let mut st = self.state.lock().unwrap();
                        st.current = tabs[0];
                        st.tabs = tabs;
                    }
                    self.recreate_tabs.put(());
                    self.notifier.notify();
                }
                SettingChange::HideCollaborators => self.invalidate(MusicType::Artists, Instructions::Diff, true),
                SettingChange::ListSort(k) => {
                    let kind = match k {
                        ListSortKey::Songs => MusicType::Songs,
                        ListSortKey::Albums => MusicType::Albums,
                        ListSortKey::Artists => MusicType::Artists,
                        ListSortKey::Genres => MusicType::Genres,
                        ListSortKey::Playlists => MusicType::Playlists,
                        _ => return,
                    };
                    self.invalidate(kind, Instructions::Replace { from: 0 }, true);
                }
                SettingChange::Playback => self.notifier.notify(),
                _ => {}
            },
            AppEvent::Playback(_) => self.notifier.notify(),
        }
    }

    fn generate(&self, lib: &Library, kind: MusicType) -> Vec<Music> {
        let settings = self.rt.settings();
        let sort = settings.sort(ListSortKey::home(kind));
        match kind {
            MusicType::Songs => {
                let all: Vec<_> = (0..lib.songs().len() as u32).map(musikr::SongId).collect();
                sort.sorted_songs(lib, &all).into_iter().map(Music::Song).collect()
            }
            MusicType::Albums => {
                let all: Vec<_> = (0..lib.albums().len() as u32).map(musikr::AlbumId).collect();
                sort.sorted_albums(lib, &all).into_iter().map(Music::Album).collect()
            }
            MusicType::Artists => {
                let all: Vec<_> = (0..lib.artists().len() as u32).map(musikr::ArtistId).collect();
                let hide = settings.hide_collaborators();
                sort.sorted_artists(lib, &all)
                    .into_iter()
                    .filter(|a| !hide || !lib.artist(*a).explicit_albums.is_empty())
                    .map(Music::Artist)
                    .collect()
            }
            MusicType::Genres => {
                let all: Vec<_> = (0..lib.genres().len() as u32).map(musikr::GenreId).collect();
                sort.sorted_genres(lib, &all).into_iter().map(Music::Genre).collect()
            }
            MusicType::Playlists => sort.sorted_playlists(lib).into_iter().map(Music::Playlist).collect(),
        }
    }

    fn invalidate(&self, kind: MusicType, instructions: Instructions, notify: bool) {
        let lib = self.rt.library();
        let list = lib.as_ref().map(|l| self.generate(l, kind)).unwrap_or_default();
        {
            let mut st = self.state.lock().unwrap();
            st.library = lib;
            st.lists.insert(kind, list);
        }
        self.instructions.lock().unwrap().insert(kind, instructions);
        if notify {
            self.notifier.notify();
        }
    }

    /// Change notification.
    pub fn notifier(&self) -> &Notifier {
        &self.notifier
    }

    /// Take the pending update instructions of a tab.
    pub fn take_instructions(&self, kind: MusicType) -> Option<Instructions> {
        self.instructions.lock().unwrap().remove(&kind)
    }

    /// The visible tabs, in order. A single tab hides the tab strip.
    pub fn tabs(&self) -> Vec<MusicType> {
        self.state.lock().unwrap().tabs.clone()
    }

    /// Whether the tab strip shows.
    pub fn show_tab_strip(&self) -> bool {
        self.state.lock().unwrap().tabs.len() > 1
    }

    /// The current tab.
    pub fn current_tab(&self) -> MusicType {
        self.state.lock().unwrap().current
    }

    /// The pager moved (`synchronizeTabPosition`).
    pub fn synchronize_tab_position(&self, position: usize) {
        {
            let mut st = self.state.lock().unwrap();
            let Some(kind) = st.tabs.get(position).copied() else { return };
            st.current = kind;
        }
        self.notifier.notify();
    }

    /// Fast scrolling started/stopped.
    pub fn set_fast_scrolling(&self, v: bool) {
        self.state.lock().unwrap().fast_scrolling = v;
        self.notifier.notify();
    }

    /// The library snapshot the lists were built from.
    pub fn library(&self) -> Option<Library> {
        self.state.lock().unwrap().library.clone()
    }

    /// Whether there is no music (`empty`).
    pub fn is_empty(&self) -> bool {
        self.state.lock().unwrap().library.as_ref().is_none_or(|l| l.is_empty())
    }

    /// The items of a tab.
    pub fn list(&self, kind: MusicType) -> Vec<Music> {
        self.state.lock().unwrap().lists.get(&kind).cloned().unwrap_or_default()
    }

    /// Number of items in a tab.
    pub fn len(&self, kind: MusicType) -> usize {
        self.state.lock().unwrap().lists.get(&kind).map_or(0, Vec::len)
    }

    /// The row at `index` of a tab.
    pub fn row(&self, kind: MusicType, index: usize) -> Option<Row> {
        let st = self.state.lock().unwrap();
        let lib = st.library.as_ref()?;
        let m = *st.lists.get(&kind)?.get(index)?;
        Some(super::row(lib, m))
    }

    /// All rows of a tab.
    pub fn rows(&self, kind: MusicType) -> Vec<Row> {
        let st = self.state.lock().unwrap();
        let Some(lib) = st.library.as_ref() else { return Vec::new() };
        st.lists.get(&kind).map(|l| l.iter().map(|m| super::row(lib, *m)).collect()).unwrap_or_default()
    }

    /// The sort of a tab.
    pub fn sort(&self, kind: MusicType) -> Sort {
        self.rt.settings().sort(ListSortKey::home(kind))
    }

    /// The sort dialog for the current tab (`action_sort`).
    pub fn sort_dialog(&self) -> SortDialogState {
        let key = ListSortKey::home(self.current_tab());
        SortDialogState::new(key.choices(), Some(self.rt.settings().sort(key)))
    }

    /// Apply a sort to a tab (`applySongSort` ...).
    pub fn apply_sort(&self, kind: MusicType, sort: Sort) {
        self.rt.settings().set_sort(ListSortKey::home(kind), sort);
    }

    /// Fast scroll popup text.
    pub fn popup(&self, kind: MusicType, index: usize) -> Option<String> {
        let st = self.state.lock().unwrap();
        let lib = st.library.as_ref()?;
        let m = st.lists.get(&kind)?.get(index)?;
        super::popup(lib, m, self.rt.settings().sort(ListSortKey::home(kind)))
    }

    /// The "now playing" highlight of a tab.
    pub fn playing(&self, kind: MusicType, playback: &super::PlaybackViewModel) -> PlayingIndicator {
        let is_playing = playback.is_playing();
        let song = playback.song();
        let parent = playback.parent();
        let music = match (kind, parent) {
            (MusicType::Songs, None) => {
                let lib = self.library();
                song.and_then(|s| lib.and_then(|l| l.find_song(&s.music_uid())).map(Music::Song))
            }
            (MusicType::Albums, Some(ParentRef::Album(a))) => Some(Music::Album(a)),
            (MusicType::Artists, Some(ParentRef::Artist(a))) => Some(Music::Artist(a)),
            (MusicType::Genres, Some(ParentRef::Genre(g))) => Some(Music::Genre(g)),
            (MusicType::Playlists, Some(ParentRef::Playlist(p))) => {
                let lib = self.library();
                let contains = song.zip(lib).is_some_and(|(s, l)| {
                    l.find_playlist(&p).is_some_and(|pl| l.find_song(&s.music_uid()).is_some_and(|id| pl.songs.contains(&id)))
                });
                contains.then_some(Music::Playlist(p))
            }
            _ => None,
        };
        PlayingIndicator { music, is_playing }
    }

    /// The empty placeholder of a tab.
    pub fn empty_state(&self, kind: MusicType) -> EmptyState {
        let empty = self.is_empty();
        let indexing = self.rt.music().indexing_state();
        let message = Text::res(match kind {
            MusicType::Songs => "lng_empty_songs",
            MusicType::Albums => "lng_empty_albums",
            MusicType::Artists => "lng_empty_artists",
            MusicType::Genres => "lng_empty_genres",
            MusicType::Playlists => "lng_empty_playlists",
        });
        let locations_visible = indexing.is_none() || (empty && matches!(indexing, Some(IndexingState::Completed(_))));
        let locations = locations_visible.then(|| (Text::res("set_locations"), EmptyAction::ChooseLocations));
        if kind == MusicType::Playlists {
            let has_playlists = self.len(MusicType::Playlists) > 0;
            if !empty && !has_playlists {
                return EmptyState {
                    list_hidden: false,
                    visible: true,
                    message,
                    action: Some((Text::res("lbl_new_playlist"), EmptyAction::NewPlaylist)),
                };
            }
            return EmptyState { list_hidden: empty, visible: empty || !has_playlists, message, action: locations };
        }
        EmptyState { list_hidden: empty, visible: empty, message, action: locations }
    }

    /// The indexing indicator (`updateIndexerState`).
    pub fn indexer_indicator(&self) -> IndexerIndicator {
        match self.rt.music().indexing_state() {
            None | Some(IndexingState::Completed(None)) => IndexerIndicator::Hidden,
            Some(IndexingState::Completed(Some(e))) => IndexerIndicator::Error(e),
            Some(IndexingState::Indexing(musikr::IndexingProgress::Indeterminate)) => IndexerIndicator::Indeterminate,
            Some(IndexingState::Indexing(musikr::IndexingProgress::Songs { loaded, explored })) => {
                IndexerIndicator::Progress { loaded, explored }
            }
        }
    }

    /// Which FAB shows (`updateFabVisibility`). `on_home` / `sheet_rising` come from the UI.
    pub fn fab(&self, on_home: bool, sheet_rising: bool) -> Fab {
        let st = self.state.lock().unwrap();
        let songs_empty = st.lists.get(&MusicType::Songs).is_none_or(Vec::is_empty);
        if !on_home || sheet_rising || songs_empty || st.fast_scrolling {
            Fab::Hidden
        } else if st.current == MusicType::Playlists {
            Fab::NewPlaylist
        } else {
            Fab::Shuffle
        }
    }

    /// Request settings / about / locations.
    pub fn show(&self, outer: Outer) {
        self.show_outer.put(outer);
        self.notifier.notify();
    }

    /// The empty placeholder's "Music folders" button.
    pub fn start_choose_music_locations(&self) {
        self.choose_music_locations.put(());
        self.notifier.notify();
    }
}

impl ViewModels {
    /// A home row was clicked (`onRealClick`). Toggles selection instead while selecting.
    pub fn home_click(&self, uid: &Uid) {
        if !self.list.selected().is_empty() {
            return self.list.select(uid);
        }
        let Some(lib) = self.runtime.library() else { return };
        match super::find_music(&lib, uid) {
            Some(Music::Song(_)) => self.playback.play(uid, &play_in_list_with(self.runtime.settings())),
            Some(Music::Album(_)) => self.detail.show(Show::AlbumDetails(*uid)),
            Some(Music::Artist(_)) => self.detail.show(Show::ArtistDetails(*uid)),
            Some(Music::Genre(_)) => self.detail.show(Show::GenreDetails(*uid)),
            Some(Music::Playlist(_)) => self.detail.show(Show::PlaylistDetails(*uid)),
            None => {}
        }
    }

    /// A row's menu button (`onOpenMenu`) in home or search.
    pub fn home_menu(&self, uid: &Uid, context: MenuContext) {
        let Some(lib) = self.runtime.library() else { return };
        let Some(music) = super::find_music(&lib, uid) else { return };
        let res = menu_for(&music, context);
        let target = match music {
            Music::Song(_) => MenuTarget::Song { uid: *uid, play_with: play_in_list_with(self.runtime.settings()) },
            Music::Album(_) => MenuTarget::Album(*uid),
            Music::Artist(_) => MenuTarget::Artist(*uid),
            Music::Genre(_) => MenuTarget::Genre(*uid),
            Music::Playlist(_) => MenuTarget::Playlist(*uid),
        };
        self.list.open_menu(Menu { res, target });
    }

    /// A speed dial action (`onActionSelected`).
    pub fn speed_dial(&self, action: SpeedDialAction) {
        match action {
            SpeedDialAction::NewPlaylist => self.music.create_playlist(None, &[], super::music::NewReason::New),
            SpeedDialAction::ImportPlaylist => self.music.request_import(None),
        }
    }

    /// The empty placeholder's button.
    pub fn empty_action(&self, action: EmptyAction) {
        match action {
            EmptyAction::ChooseLocations => self.home.start_choose_music_locations(),
            EmptyAction::NewPlaylist => self.music.create_playlist(None, &[], super::music::NewReason::New),
        }
    }
}
