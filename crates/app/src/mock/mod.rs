//! Mock data layer: a fake library plus a controller that implements every UI callback, so the
//! whole UI can be exercised on the desktop (and in the screenshot harness) without the core.
//! It doubles as the reference for how the real core view models drive the UI contract.

pub mod covers;
pub mod library;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use coverture_ui::{Icon, Image, Model, ModelNotify, ModelRc, SharedString, Timer, TimerMode, VecModel};

use crate::support::{self, ThemeConfig, ThemeMode};
use crate::*;
use covers::CoverCache;
use library::Library;

/// A music item reference.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Item {
    Song(usize),
    Album(usize),
    Artist(usize),
    Genre(usize),
    Playlist(usize),
}

impl Item {
    fn from(t: MusicType, id: i32) -> Self {
        let id = id.max(0) as usize;
        match t {
            MusicType::Song => Item::Song(id),
            MusicType::Album => Item::Album(id),
            MusicType::Artist => Item::Artist(id),
            MusicType::Genre => Item::Genre(id),
            MusicType::Playlist => Item::Playlist(id),
        }
    }
    fn music_type(self) -> MusicType {
        match self {
            Item::Song(_) => MusicType::Song,
            Item::Album(_) => MusicType::Album,
            Item::Artist(_) => MusicType::Artist,
            Item::Genre(_) => MusicType::Genre,
            Item::Playlist(_) => MusicType::Playlist,
        }
    }
}

/// What a list row shows.
#[derive(Clone, Debug)]
pub enum RowSpec {
    Item(Item),
    AlbumSong(usize),
    EditableSong(usize),
    Header(&'static str),
    SortHeader(&'static str),
    EditHeader(&'static str),
    Disc(u32, String),
    Divider,
}

impl RowSpec {
    fn kind(&self) -> RowKind {
        match self {
            RowSpec::Item(Item::Song(_)) => RowKind::Song,
            RowSpec::Item(Item::Album(_)) => RowKind::Album,
            RowSpec::Item(Item::Artist(_)) => RowKind::Artist,
            RowSpec::Item(Item::Genre(_)) => RowKind::Genre,
            RowSpec::Item(Item::Playlist(_)) => RowKind::Playlist,
            RowSpec::AlbumSong(_) => RowKind::AlbumSong,
            RowSpec::EditableSong(_) => RowKind::EditableSong,
            RowSpec::Header(_) => RowKind::Header,
            RowSpec::SortHeader(_) => RowKind::SortHeader,
            RowSpec::EditHeader(_) => RowKind::EditHeader,
            RowSpec::Disc(..) => RowKind::DiscHeader,
            RowSpec::Divider => RowKind::Divider,
        }
    }
}

/// Shared read-only data + the bits of state rows depend on.
pub struct Ctx {
    pub lib: Library,
    pub covers: CoverCache,
    pub current_song: Cell<Option<usize>>,
    pub selection: RefCell<Vec<Item>>,
}

impl Ctx {
    fn item_cover(&self, item: Item) -> Image {
        let lib = &self.lib;
        match item {
            Item::Song(s) => self.covers.small(lib.song_cover_seed(s)),
            Item::Album(a) => self.covers.small(lib.albums[a].cover_seed),
            Item::Artist(a) => lib.artists[a]
                .albums
                .first()
                .map(|al| self.covers.small(lib.albums[*al].cover_seed))
                .unwrap_or_default(),
            Item::Genre(g) => lib.genres[g].songs.first().map(|s| self.covers.small(lib.song_cover_seed(*s))).unwrap_or_default(),
            Item::Playlist(p) => {
                lib.playlists[p].songs.first().map(|s| self.covers.small(lib.song_cover_seed(*s))).unwrap_or_default()
            }
        }
    }

    pub fn build_row(&self, spec: &RowSpec) -> ListRow {
        let lib = &self.lib;
        let mut r = ListRow::default();
        let sel = self.selection.borrow();
        match spec {
            RowSpec::Item(item) => {
                r.r#type = item.music_type();
                r.cover = self.item_cover(*item);
                r.selected = sel.contains(item);
                r.info = InfoKind::Text;
                match *item {
                    Item::Song(s) => {
                        let song = &lib.songs[s];
                        r.kind = RowKind::Song;
                        r.id = s as i32;
                        r.title = song.name.as_str().into();
                        r.subtitle = lib.artist_names(&song.artists).into();
                        r.active = self.current_song.get() == Some(s);
                    }
                    Item::Album(a) => {
                        let al = &lib.albums[a];
                        r.kind = RowKind::Album;
                        r.id = a as i32;
                        r.title = al.name.as_str().into();
                        r.subtitle = lib.artist_names(&al.artists).into();
                        r.active = self.current_song.get().map(|s| lib.songs[s].album == a).unwrap_or(false);
                    }
                    Item::Artist(a) => {
                        let ar = &lib.artists[a];
                        r.kind = RowKind::Artist;
                        r.id = a as i32;
                        r.title = ar.name.as_str().into();
                        r.info = InfoKind::AlbumSongCounts;
                        r.count_a = ar.albums.len() as i32;
                        r.count_b = ar.songs.len() as i32;
                    }
                    Item::Genre(g) => {
                        let ge = &lib.genres[g];
                        r.kind = RowKind::Genre;
                        r.id = g as i32;
                        r.title = ge.name.as_str().into();
                        r.info = InfoKind::ArtistSongCounts;
                        r.count_a = ge.artists.len() as i32;
                        r.count_b = ge.songs.len() as i32;
                    }
                    Item::Playlist(p) => {
                        let pl = &lib.playlists[p];
                        r.kind = RowKind::Playlist;
                        r.id = p as i32;
                        r.title = pl.name.as_str().into();
                        r.info = InfoKind::SongCount;
                        r.count_a = pl.songs.len() as i32;
                    }
                }
            }
            RowSpec::AlbumSong(s) => {
                let song = &lib.songs[*s];
                r.kind = RowKind::AlbumSong;
                r.r#type = MusicType::Song;
                r.id = *s as i32;
                r.title = song.name.as_str().into();
                r.number = song.track as i32;
                r.subtitle = support::format_duration_ms(song.duration_ms).into();
                r.extra = r.subtitle.clone();
                r.active = self.current_song.get() == Some(*s);
                r.selected = sel.contains(&Item::Song(*s));
            }
            RowSpec::EditableSong(s) => {
                let song = &lib.songs[*s];
                r.kind = RowKind::EditableSong;
                r.r#type = MusicType::Song;
                r.id = *s as i32;
                r.title = song.name.as_str().into();
                r.subtitle = lib.artist_names(&song.artists).into();
                r.cover = self.covers.small(lib.song_cover_seed(*s));
                r.active = self.current_song.get() == Some(*s);
            }
            RowSpec::Header(k) => {
                r.kind = RowKind::Header;
                r.title_key = (*k).into();
            }
            RowSpec::SortHeader(k) => {
                r.kind = RowKind::SortHeader;
                r.title_key = (*k).into();
            }
            RowSpec::EditHeader(k) => {
                r.kind = RowKind::EditHeader;
                r.title_key = (*k).into();
            }
            RowSpec::Disc(n, name) => {
                r.kind = RowKind::DiscHeader;
                r.number = *n as i32;
                r.extra = name.as_str().into();
            }
            RowSpec::Divider => r.kind = RowKind::Divider,
        }
        r
    }
}

/// A lazily materialised list model: rows (and their covers) are only built when the view asks
/// for them, so 10k+ row lists cost nothing until scrolled into view.
pub struct LazyRows {
    specs: RefCell<Vec<RowSpec>>,
    /// Mixed-type lists (search, detail) encode the type in the id: `type * TAG + id`.
    tagged: Cell<bool>,
    notify: ModelNotify,
    ctx: Rc<Ctx>,
}

impl LazyRows {
    pub fn new(ctx: Rc<Ctx>) -> Rc<Self> {
        Rc::new(Self { specs: RefCell::default(), tagged: Cell::new(false), notify: ModelNotify, ctx })
    }
    pub fn set(&self, specs: Vec<RowSpec>) {
        *self.specs.borrow_mut() = specs;
        self.notify.reset();
    }
    pub fn spec(&self, i: usize) -> Option<RowSpec> {
        self.specs.borrow().get(i).cloned()
    }
    pub fn specs(&self) -> Vec<RowSpec> {
        self.specs.borrow().clone()
    }
    /// Re-render every row (selection / playing state changed). Only instantiated rows do work.
    pub fn refresh(&self) {
        for i in 0..self.specs.borrow().len() {
            self.notify.row_changed(i);
        }
    }
}

impl Model for LazyRows {
    type Data = ListRow;
    fn row_count(&self) -> usize {
        self.specs.borrow().len()
    }
    fn row_data(&self, row: usize) -> Option<ListRow> {
        let spec = self.specs.borrow().get(row).cloned()?;
        let mut r = self.ctx.build_row(&spec);
        if self.tagged.get() {
            r.id = tag_id(r.r#type, r.id);
        }
        Some(r)
    }
    fn class(&self, row: usize) -> Option<u32> {
        self.specs.borrow().get(row).map(|s| s.kind() as u32)
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum SortTarget {
    Home(usize),
    Detail,
}

#[derive(Clone, Debug)]
struct NavEntry {
    screen: Screen,
    item: Option<Item>,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum MenuTarget {
    Item(Item, &'static str),
    Detail(Item),
    Playback,
    Selection,
}

// Sort modes: (string key, id)
const M_NAME: i32 = 0;
const M_ARTIST: i32 = 1;
const M_ALBUM: i32 = 2;
const M_DATE: i32 = 3;
const M_DURATION: i32 = 4;
const M_COUNT: i32 = 5;
const M_ADDED: i32 = 6;
const M_TRACK: i32 = 7;

fn sort_modes(kind: HomeTabKind) -> &'static [(&'static str, i32)] {
    match kind {
        HomeTabKind::Songs => &[
            ("lbl_name", M_NAME),
            ("lbl_artist", M_ARTIST),
            ("lbl_album", M_ALBUM),
            ("lbl_date", M_DATE),
            ("lbl_duration", M_DURATION),
            ("lbl_date_added", M_ADDED),
        ],
        HomeTabKind::Albums => &[
            ("lbl_name", M_NAME),
            ("lbl_artist", M_ARTIST),
            ("lbl_date", M_DATE),
            ("lbl_duration", M_DURATION),
            ("lbl_song_count", M_COUNT),
            ("lbl_date_added", M_ADDED),
        ],
        _ => &[("lbl_name", M_NAME), ("lbl_duration", M_DURATION), ("lbl_song_count", M_COUNT)],
    }
}

struct State {
    nav: Vec<NavEntry>,
    home_sort: [(i32, bool); 5],
    detail_sort: (i32, bool),
    sort_target: SortTarget,
    search_query: String,
    search_filter: SearchFilter,
    menu_target: Option<MenuTarget>,
    pending_add: Vec<usize>,
    editing: Option<(usize, Vec<usize>)>,
    queue: Vec<usize>,
    qindex: usize,
    pos_ms: u64,
    playing: bool,
    repeat: RepeatMode,
    shuffled: bool,
    parent_name: String,
    theme: ThemeConfig,
    tabs: Vec<TabSetting>,
    music_locations: Vec<String>,
    filtered_locations: Vec<String>,
    rename_target: Option<usize>,
}

/// The mock application controller.
pub struct MockApp {
    pub ui: crate::handle::Weak<AppWindow>,
    pub ctx: Rc<Ctx>,
    pub home: [Rc<LazyRows>; 5],
    pub detail: Rc<LazyRows>,
    pub search: Rc<LazyRows>,
    pub queue: Rc<LazyRows>,
    pub choices: Rc<LazyRows>,
    state: RefCell<State>,
    ticker: Timer,
}

const HOME_KINDS: [HomeTabKind; 5] =
    [HomeTabKind::Songs, HomeTabKind::Albums, HomeTabKind::Artists, HomeTabKind::Genres, HomeTabKind::Playlists];

fn kind_index(k: HomeTabKind) -> usize {
    HOME_KINDS.iter().position(|x| *x == k).unwrap_or(0)
}

fn sort_key_name(s: &str) -> String {
    let lower = s.to_lowercase();
    let trimmed = lower.strip_prefix("the ").or_else(|| lower.strip_prefix("a ")).unwrap_or(&lower);
    trimmed.to_string()
}

impl MockApp {
    pub fn new(ui: &AppWindow, songs: usize) -> Rc<Self> {
        let ctx = Rc::new(Ctx {
            lib: Library::generate(songs),
            covers: CoverCache::default(),
            current_song: Cell::new(None),
            selection: RefCell::default(),
        });
        let mk = || LazyRows::new(ctx.clone());
        let app = Rc::new(MockApp {
            ui: ui.as_weak(),
            home: [mk(), mk(), mk(), mk(), mk()],
            detail: mk(),
            search: mk(),
            queue: mk(),
            choices: mk(),
            ctx,
            state: RefCell::new(State {
                nav: vec![NavEntry { screen: Screen::Home, item: None }],
                home_sort: [(M_NAME, true); 5],
                detail_sort: (M_TRACK, true),
                sort_target: SortTarget::Home(0),
                search_query: String::new(),
                search_filter: SearchFilter::All,
                menu_target: None,
                pending_add: vec![],
                editing: None,
                queue: vec![],
                qindex: 0,
                pos_ms: 0,
                playing: false,
                repeat: RepeatMode::None,
                shuffled: false,
                parent_name: String::new(),
                theme: ThemeConfig::default(),
                tabs: HOME_KINDS.iter().map(|k| TabSetting { kind: *k, visible: true }).collect(),
                music_locations: vec!["/storage/emulated/0/Music".into()],
                filtered_locations: vec!["/storage/emulated/0/Music/Podcasts".into()],
                rename_target: None,
            }),
            ticker: Timer::default(),
        });
        app.detail.tagged.set(true);
        app.search.tagged.set(true);
        app.choices.tagged.set(false);
        app.install(ui);
        app
    }

    fn ui(&self) -> AppWindow {
        self.ui.upgrade().expect("window gone")
    }

    // -----------------------------------------------------------------------------------------
    // Setup

    fn install(self: &Rc<Self>, ui: &AppWindow) {
        // Models
        let hs = ui.global::<HomeState>();
        hs.set_songs(ModelRc::from(self.home[0].clone()));
        hs.set_albums(ModelRc::from(self.home[1].clone()));
        hs.set_artists(ModelRc::from(self.home[2].clone()));
        hs.set_genres(ModelRc::from(self.home[3].clone()));
        hs.set_playlists(ModelRc::from(self.home[4].clone()));
        ui.global::<DetailState>().set_rows(ModelRc::from(self.detail.clone()));
        ui.global::<SearchState>().set_rows(ModelRc::from(self.search.clone()));
        ui.global::<QueueState>().set_rows(ModelRc::from(self.queue.clone()));
        ui.global::<PlaylistDialogState>().set_choices(ModelRc::from(self.choices.clone()));
        self.rebuild_home();

        let lib = &self.ctx.lib;
        let about = ui.global::<AboutState>();
        about.set_version(env!("CARGO_PKG_VERSION").into());
        about.set_songs(lib.songs.len() as i32);
        about.set_albums(lib.albums.len() as i32);
        about.set_artists(lib.artists.iter().filter(|a| !a.songs.is_empty()).count() as i32);
        about.set_genres(lib.genres.len() as i32);
        about.set_total_duration(support::format_duration_ms(lib.songs.iter().map(|s| s.duration_ms).sum()).into());
        about.set_total_size(support::format_size(lib.songs.iter().map(|s| s.size).sum()).into());

        self.apply_settings_to_ui();
        self.wire_nav();
        self.wire_home();
        self.wire_selection();
        self.wire_detail();
        self.wire_search();
        self.wire_playback();
        self.wire_dialogs();
        self.wire_settings();

        let weak = Rc::downgrade(self);
        self.ticker.start(TimerMode::Repeated, std::time::Duration::from_millis(250), move || {
            if let Some(app) = weak.upgrade() {
                app.tick(250);
            }
        });
    }

    fn apply_settings_to_ui(&self) {
        let ui = self.ui();
        let st = self.state.borrow();
        support::apply_theme(&ui, &st.theme);
        let s = ui.global::<SettingsState>();
        s.set_theme(st.theme.choice());
        s.set_accent(st.theme.accent as i32);
        s.set_accents(ModelRc::new(VecModel::from(support::accent_choices(&st.theme))));
        s.set_round_mode(st.theme.round);
        s.set_tabs(ModelRc::new(VecModel::from(st.tabs.clone())));
        let locs = |v: &Vec<String>| ModelRc::new(VecModel::from(v.iter().map(|p| LocationRow { path: p.into() }).collect::<Vec<_>>()));
        s.set_music_locations(locs(&st.music_locations));
        s.set_filtered_locations(locs(&st.filtered_locations));
        let visible: Vec<HomeTabKind> = st.tabs.iter().filter(|t| t.visible).map(|t| t.kind).collect();
        ui.global::<HomeState>().set_tabs(ModelRc::new(VecModel::from(visible)));
    }

    /// Changes the theme (used by the harness and settings).
    pub fn set_theme(&self, f: impl FnOnce(&mut ThemeConfig)) {
        f(&mut self.state.borrow_mut().theme);
        self.apply_settings_to_ui();
    }

    // -----------------------------------------------------------------------------------------
    // Lists

    fn sorted_items(&self, kind: HomeTabKind, mode: i32, asc: bool) -> Vec<Item> {
        let lib = &self.ctx.lib;
        let mut v: Vec<Item> = match kind {
            HomeTabKind::Songs => (0..lib.songs.len()).map(Item::Song).collect(),
            HomeTabKind::Albums => (0..lib.albums.len()).map(Item::Album).collect(),
            HomeTabKind::Artists => (0..lib.artists.len()).filter(|a| !lib.artists[*a].songs.is_empty()).map(Item::Artist).collect(),
            HomeTabKind::Genres => (0..lib.genres.len()).map(Item::Genre).collect(),
            HomeTabKind::Playlists => (0..lib.playlists.len()).map(Item::Playlist).collect(),
        };
        let name = |i: &Item| -> String {
            sort_key_name(match *i {
                Item::Song(s) => &lib.songs[s].name,
                Item::Album(a) => &lib.albums[a].name,
                Item::Artist(a) => &lib.artists[a].name,
                Item::Genre(g) => &lib.genres[g].name,
                Item::Playlist(p) => &lib.playlists[p].name,
            })
        };
        let songs_of = |i: &Item| -> Vec<usize> { self.songs_of(*i) };
        match mode {
            M_ARTIST => v.sort_by_cached_key(|i| match *i {
                Item::Song(s) => (sort_key_name(&lib.artist_names(&lib.songs[s].artists)), name(i)),
                Item::Album(a) => (sort_key_name(&lib.artist_names(&lib.albums[a].artists)), name(i)),
                _ => (name(i), String::new()),
            }),
            M_ALBUM => v.sort_by_cached_key(|i| match *i {
                Item::Song(s) => (sort_key_name(&lib.albums[lib.songs[s].album].name), lib.songs[s].track),
                _ => (name(i), 0),
            }),
            M_DATE => v.sort_by_cached_key(|i| match *i {
                Item::Song(s) => lib.albums[lib.songs[s].album].year.unwrap_or(0),
                Item::Album(a) => lib.albums[a].year.unwrap_or(0),
                _ => 0,
            }),
            M_DURATION => v.sort_by_cached_key(|i| lib.total_duration_ms(&songs_of(i))),
            M_COUNT => v.sort_by_cached_key(|i| songs_of(i).len()),
            M_ADDED => v.sort_by_cached_key(|i| songs_of(i).iter().map(|s| lib.songs[*s].date_added).min().unwrap_or(0)),
            _ => v.sort_by_cached_key(name),
        }
        if !asc {
            v.reverse();
        }
        v
    }

    fn rebuild_home(&self) {
        let sorts = self.state.borrow().home_sort;
        for (i, k) in HOME_KINDS.iter().enumerate() {
            let (m, asc) = sorts[i];
            let items = self.sorted_items(*k, m, asc);
            self.home[i].set(items.into_iter().map(RowSpec::Item).collect());
        }
    }

    pub fn songs_of(&self, item: Item) -> Vec<usize> {
        let lib = &self.ctx.lib;
        match item {
            Item::Song(s) => vec![s],
            Item::Album(a) => lib.albums[a].songs.clone(),
            Item::Artist(a) => lib.artists[a].songs.clone(),
            Item::Genre(g) => lib.genres[g].songs.clone(),
            Item::Playlist(p) => lib.playlists[p].songs.clone(),
        }
    }

    fn item_name(&self, item: Item) -> String {
        let lib = &self.ctx.lib;
        match item {
            Item::Song(s) => lib.songs[s].name.clone(),
            Item::Album(a) => lib.albums[a].name.clone(),
            Item::Artist(a) => lib.artists[a].name.clone(),
            Item::Genre(g) => lib.genres[g].name.clone(),
            Item::Playlist(p) => lib.playlists[p].name.clone(),
        }
    }

    fn popup_text(&self, model: &LazyRows, index: usize, mode: i32) -> SharedString {
        let lib = &self.ctx.lib;
        let Some(RowSpec::Item(item)) = model.spec(index) else { return "".into() };
        let first = |s: &str| -> SharedString {
            sort_key_name(s).chars().next().map(|c| c.to_uppercase().to_string()).unwrap_or_default().into()
        };
        match (mode, item) {
            (M_ARTIST, Item::Song(s)) => first(&lib.artist_names(&lib.songs[s].artists)),
            (M_ARTIST, Item::Album(a)) => first(&lib.artist_names(&lib.albums[a].artists)),
            (M_ALBUM, Item::Song(s)) => first(&lib.albums[lib.songs[s].album].name),
            (M_DATE, Item::Song(s)) => lib.albums[lib.songs[s].album].year.map(|y| y.to_string()).unwrap_or("-".into()).into(),
            (M_DATE, Item::Album(a)) => lib.albums[a].year.map(|y| y.to_string()).unwrap_or("-".into()).into(),
            (M_DURATION, i) => support::format_duration_ms(lib.total_duration_ms(&self.songs_of(i))).into(),
            (M_COUNT, i) => self.songs_of(i).len().to_string().into(),
            (M_ADDED, _) => "".into(),
            (_, i) => first(&self.item_name(i)),
        }
    }

    fn refresh_rows(&self) {
        for m in self.home.iter().chain([&self.detail, &self.search, &self.queue]) {
            m.refresh();
        }
    }

    // -----------------------------------------------------------------------------------------
    // Navigation

    fn wire_nav(self: &Rc<Self>) {
        let ui = self.ui();
        let nav = ui.global::<Nav>();
        let a = self.clone();
        nav.on_back(move || a.back());
        let a = self.clone();
        nav.on_navigate(move |s| a.navigate(s, None));
        let a = self.clone();
        nav.on_show_item(move |t, id| a.show_item(Item::from(t, id)));
        let a = self.clone();
        nav.on_dismiss_dialog(move || {
            a.state.borrow_mut().menu_target = None;
        });
    }

    pub fn navigate(&self, screen: Screen, item: Option<Item>) {
        let ui = self.ui();
        self.state.borrow_mut().nav.push(NavEntry { screen, item });
        self.clear_selection();
        if screen == Screen::Search {
            self.update_search();
        }
        let nav = ui.global::<Nav>();
        nav.set_direction(1);
        nav.set_can_go_back(true);
        nav.set_sheet_expansion(0.0);
        nav.set_queue_expansion(0.0);
        nav.set_screen(screen);
    }

    pub fn back(&self) {
        let ui = self.ui();
        let nav = ui.global::<Nav>();
        if ui.invoke_handle_back() {
            return;
        }
        let entry = {
            let mut st = self.state.borrow_mut();
            if st.nav.len() <= 1 {
                return;
            }
            st.nav.pop();
            st.editing = None;
            st.nav.last().cloned().unwrap()
        };
        ui.global::<DetailState>().set_editing(false);
        if let Some(item) = entry.item {
            self.load_detail(item);
        }
        nav.set_direction(-1);
        nav.set_can_go_back(self.state.borrow().nav.len() > 1);
        nav.set_screen(entry.screen);
    }

    pub fn show_item(&self, item: Item) {
        let item = match item {
            Item::Song(s) => Item::Album(self.ctx.lib.songs[s].album),
            i => i,
        };
        self.load_detail(item);
        self.navigate(Screen::Detail, Some(item));
    }

    fn current_detail(&self) -> Option<Item> {
        self.state.borrow().nav.last().and_then(|e| e.item)
    }

    // -----------------------------------------------------------------------------------------
    // Home

    fn wire_home(self: &Rc<Self>) {
        let ui = self.ui();
        let hs = ui.global::<HomeState>();
        let a = self.clone();
        hs.on_item_clicked(move |list, id| a.list_item_clicked(list, id));
        let a = self.clone();
        hs.on_item_long_pressed(move |list, id| a.toggle_select(Item::from(list_type(list), id)));
        let a = self.clone();
        hs.on_item_menu(move |list, id| a.open_item_menu(Item::from(list_type(list), id), list_menu_kind(list)));
        let a = self.clone();
        hs.on_shuffle_all(move || {
            let all: Vec<usize> = (0..a.ctx.lib.songs.len()).collect();
            a.play(all, 0, true, String::new());
        });
        let a = self.clone();
        hs.on_new_playlist(move || a.open_playlist_name(None, vec![]));
        let a = self.clone();
        hs.on_import_playlist(move || a.snackbar("lng_playlist_imported"));
        let a = self.clone();
        hs.on_search(move || a.navigate(Screen::Search, None));
        let a = self.clone();
        hs.on_sort(move || {
            let ui = a.ui();
            let hs = ui.global::<HomeState>();
            let tab = hs.get_current_tab().max(0) as usize;
            let kind = hs.get_tabs().row_data(tab).unwrap_or(HomeTabKind::Songs);
            a.open_sort(SortTarget::Home(kind_index(kind)));
        });
        let a = self.clone();
        hs.on_open_settings(move || a.navigate(Screen::Settings, None));
        let a = self.clone();
        hs.on_open_about(move || a.navigate(Screen::About, None));
        let a = self.clone();
        hs.on_set_locations(move || a.ui().global::<Nav>().set_dialog(DialogKind::Locations));
        let a = self.clone();
        hs.on_show_error_details(move || a.ui().global::<Nav>().set_dialog(DialogKind::ErrorDetails));
        let a = self.clone();
        hs.on_popup_text(move |list, i| {
            let idx = list_home_index(list);
            let mode = a.state.borrow().home_sort[idx].0;
            a.popup_text(&a.home[idx], i.max(0) as usize, mode)
        });
        let a = self.clone();
        hs.on_tab_selected(move |_| a.clear_selection());
        ui.global::<ErrorState>().set_trace(
            "musikr.pipeline.PipelineException: Error while indexing /storage/emulated/0/Music/Broken.flac\n\
             \tat musikr::pipeline::extract (extract.rs:214)\n\
             Caused by: symphonia::Error: malformed stream: invalid FLAC block header\n\
             \tat symphonia_bundle_flac::demuxer (demuxer.rs:88)"
                .into(),
        );
    }

    fn list_item_clicked(&self, list: ListId, id: i32) {
        let item = Item::from(list_type(list), id);
        if !self.ctx.selection.borrow().is_empty() {
            self.toggle_select(item);
            return;
        }
        match item {
            Item::Song(s) => {
                // play_in_list_with = "from all songs" (sorted like the list).
                let songs: Vec<usize> = self.home[0]
                    .specs()
                    .iter()
                    .filter_map(|r| if let RowSpec::Item(Item::Song(s)) = r { Some(*s) } else { None })
                    .collect();
                let idx = songs.iter().position(|x| *x == s).unwrap_or(0);
                self.play(songs, idx, false, String::new());
            }
            other => self.show_item(other),
        }
    }

    // -----------------------------------------------------------------------------------------
    // Selection

    fn wire_selection(self: &Rc<Self>) {
        let ui = self.ui();
        let sel = ui.global::<Selection>();
        let a = self.clone();
        sel.on_clear(move || a.clear_selection());
        let a = self.clone();
        sel.on_play_next(move || {
            let songs = a.selection_songs();
            a.queue_songs(songs, true);
            a.clear_selection();
        });
        let a = self.clone();
        sel.on_add_to_playlist(move || {
            let songs = a.selection_songs();
            a.clear_selection();
            a.open_add_to_playlist(songs);
        });
        let a = self.clone();
        sel.on_action(move |action| {
            if action == "menu" {
                a.open_menu(MenuTarget::Selection);
            } else {
                a.menu_action(MenuTarget::Selection, &action);
            }
        });
    }

    pub fn toggle_select(&self, item: Item) {
        {
            let mut sel = self.ctx.selection.borrow_mut();
            if let Some(p) = sel.iter().position(|x| *x == item) {
                sel.remove(p);
            } else {
                sel.push(item);
            }
        }
        self.ui().global::<Selection>().set_count(self.ctx.selection.borrow().len() as i32);
        self.refresh_rows();
    }

    fn clear_selection(&self) {
        if self.ctx.selection.borrow().is_empty() {
            return;
        }
        self.ctx.selection.borrow_mut().clear();
        self.ui().global::<Selection>().set_count(0);
        self.refresh_rows();
    }

    fn selection_songs(&self) -> Vec<usize> {
        self.ctx.selection.borrow().iter().flat_map(|i| self.songs_of(*i)).collect()
    }

    // -----------------------------------------------------------------------------------------
    // Detail

    pub fn load_detail(&self, item: Item) {
        let ui = self.ui();
        let lib = &self.ctx.lib;
        let mut h = DetailHeader { r#type: item.music_type(), playable: true, ..Default::default() };
        let mut rows = Vec::new();
        let (mode, asc) = self.state.borrow().detail_sort;
        let editing = self.state.borrow().editing.clone();
        match item {
            Item::Album(a) => {
                let al = &lib.albums[a];
                h.type_key = al.type_key.into();
                h.name = al.name.as_str().into();
                h.subhead = lib.artist_names(&al.artists).into();
                h.info = InfoKind::AlbumInfo;
                h.date = al.year.map(|y| y.to_string()).unwrap_or_default().into();
                h.count_a = al.songs.len() as i32;
                h.extra = support::format_duration_ms(lib.album_duration_ms(a)).into();
                h.cover = self.ctx.covers.large(al.cover_seed);
                rows.push(RowSpec::SortHeader("lbl_songs"));
                let mut songs = al.songs.clone();
                if mode == M_NAME {
                    songs.sort_by_key(|s| sort_key_name(&lib.songs[*s].name));
                }
                if !asc {
                    songs.reverse();
                }
                let mut disc = 0;
                for s in songs {
                    if !al.discs.is_empty() && mode == M_TRACK && lib.songs[s].disc != disc {
                        disc = lib.songs[s].disc;
                        let name = al.discs.iter().find(|d| d.0 == disc).map(|d| d.1.clone()).unwrap_or_default();
                        rows.push(RowSpec::Disc(disc, name));
                    }
                    rows.push(RowSpec::AlbumSong(s));
                }
            }
            Item::Artist(a) => {
                let ar = &lib.artists[a];
                h.type_key = "lbl_artist".into();
                h.name = ar.name.as_str().into();
                h.subhead = ar.genres.iter().map(|g| lib.genres[*g].name.as_str()).collect::<Vec<_>>().join(", ").into();
                h.info = InfoKind::AlbumSongCounts;
                h.count_a = ar.albums.len() as i32;
                h.count_b = ar.songs.len() as i32;
                h.cover = ar.albums.first().map(|al| self.ctx.covers.large(lib.albums[*al].cover_seed)).unwrap_or_default();
                h.playable = !ar.songs.is_empty();
                // Albums grouped by release type (lbl_albums, lbl_eps, lbl_singles, ...).
                for (key, types) in [
                    ("lbl_albums", &["lbl_album"][..]),
                    ("lbl_eps", &["lbl_ep"][..]),
                    ("lbl_singles", &["lbl_single"][..]),
                    ("lbl_compilations", &["lbl_compilation"][..]),
                    ("lbl_live_group", &["lbl_album_live"][..]),
                ] {
                    let group: Vec<usize> = ar.albums.iter().copied().filter(|al| types.contains(&lib.albums[*al].type_key)).collect();
                    if !group.is_empty() {
                        rows.push(RowSpec::Header(key));
                        rows.extend(group.into_iter().map(|al| RowSpec::Item(Item::Album(al))));
                    }
                }
                let appears: Vec<usize> = ar
                    .songs
                    .iter()
                    .map(|s| lib.songs[*s].album)
                    .filter(|al| !ar.albums.contains(al))
                    .collect::<std::collections::BTreeSet<_>>()
                    .into_iter()
                    .collect();
                if !appears.is_empty() {
                    rows.push(RowSpec::Header("lbl_appears_on"));
                    rows.extend(appears.into_iter().map(|al| RowSpec::Item(Item::Album(al))));
                }
                rows.push(RowSpec::Divider);
                rows.push(RowSpec::SortHeader("lbl_songs"));
                rows.extend(self.sort_songs(ar.songs.clone(), mode, asc).into_iter().map(|s| RowSpec::Item(Item::Song(s))));
            }
            Item::Genre(g) => {
                let ge = &lib.genres[g];
                h.type_key = "lbl_genre".into();
                h.name = ge.name.as_str().into();
                h.info = InfoKind::ArtistSongCounts;
                h.count_a = ge.artists.len() as i32;
                h.count_b = ge.songs.len() as i32;
                h.cover = ge.songs.first().map(|s| self.ctx.covers.large(lib.song_cover_seed(*s))).unwrap_or_default();
                rows.push(RowSpec::Header("lbl_artists"));
                rows.extend(ge.artists.iter().map(|a| RowSpec::Item(Item::Artist(*a))));
                rows.push(RowSpec::Divider);
                rows.push(RowSpec::SortHeader("lbl_songs"));
                rows.extend(self.sort_songs(ge.songs.clone(), mode, asc).into_iter().map(|s| RowSpec::Item(Item::Song(s))));
            }
            Item::Playlist(p) => {
                let pl = &lib.playlists[p];
                h.type_key = "lbl_playlist".into();
                h.name = pl.name.as_str().into();
                let songs = match &editing {
                    Some((ep, songs)) if *ep == p => songs.clone(),
                    _ => pl.songs.clone(),
                };
                h.info = InfoKind::SongCountDuration;
                h.count_a = songs.len() as i32;
                h.extra = support::format_duration_ms(lib.total_duration_ms(&songs)).into();
                h.cover = songs.first().map(|s| self.ctx.covers.large(lib.song_cover_seed(*s))).unwrap_or_default();
                h.playable = !songs.is_empty();
                rows.push(RowSpec::EditHeader("lbl_songs"));
                if editing.is_some() {
                    rows.extend(songs.into_iter().map(RowSpec::EditableSong));
                } else {
                    rows.extend(songs.into_iter().map(|s| RowSpec::Item(Item::Song(s))));
                }
            }
            Item::Song(_) => unreachable!(),
        }
        let ds = ui.global::<DetailState>();
        ds.set_header(h);
        self.detail.set(rows);
    }

    fn sort_songs(&self, mut songs: Vec<usize>, mode: i32, asc: bool) -> Vec<usize> {
        let lib = &self.ctx.lib;
        match mode {
            M_TRACK | M_DATE => songs.sort_by_key(|s| (lib.albums[lib.songs[*s].album].year, lib.songs[*s].album, lib.songs[*s].disc, lib.songs[*s].track)),
            M_DURATION => songs.sort_by_key(|s| lib.songs[*s].duration_ms),
            M_ALBUM => songs.sort_by_key(|s| (sort_key_name(&lib.albums[lib.songs[*s].album].name), lib.songs[*s].track)),
            _ => songs.sort_by_key(|s| sort_key_name(&lib.songs[*s].name)),
        }
        if !asc {
            songs.reverse();
        }
        songs
    }

    fn wire_detail(self: &Rc<Self>) {
        let ui = self.ui();
        let ds = ui.global::<DetailState>();
        let a = self.clone();
        ds.on_play(move || {
            if let Some(item) = a.current_detail() {
                a.play(a.detail_songs(), 0, false, a.item_name(item));
            }
        });
        let a = self.clone();
        ds.on_shuffle(move || {
            if let Some(item) = a.current_detail() {
                a.play(a.detail_songs(), 0, true, a.item_name(item));
            }
        });
        let a = self.clone();
        ds.on_subhead_clicked(move || {
            if let Some(Item::Album(al)) = a.current_detail() {
                let artists = a.ctx.lib.albums[al].artists.clone();
                a.pick_artist(artists, false);
            }
        });
        let a = self.clone();
        ds.on_item_clicked(move |id| {
            let Some(parent) = a.current_detail() else { return };
            let Some(item) = untag_id(id) else { return };
            if !a.ctx.selection.borrow().is_empty() {
                a.toggle_select(item);
                return;
            }
            match item {
                Item::Song(s) => {
                    // play_in_parent_with = none -> play from the shown parent.
                    let songs = a.detail_songs();
                    let idx = songs.iter().position(|x| *x == s).unwrap_or(0);
                    a.play(songs, idx, false, a.item_name(parent));
                }
                other => a.show_item(other),
            }
        });
        let a = self.clone();
        ds.on_item_long_pressed(move |id| {
            if let Some(i) = a.detail_item_by_id(id) {
                a.toggle_select(i);
            }
        });
        let a = self.clone();
        ds.on_item_menu(move |id| {
            let parent = a.current_detail();
            if let Some(i) = a.detail_item_by_id(id) {
                let kind = match (parent, i) {
                    (Some(Item::Album(_)), _) => "album_song",
                    (Some(Item::Artist(_)), Item::Album(_)) => "artist_album",
                    (Some(Item::Artist(_)), _) => "artist_song",
                    (Some(Item::Playlist(_)), _) => "playlist_song",
                    (_, Item::Artist(_)) => "parent",
                    _ => "song",
                };
                a.open_item_menu(i, kind);
            }
        });
        let a = self.clone();
        ds.on_header_sort(move |_| a.open_sort(SortTarget::Detail));
        let a = self.clone();
        ds.on_header_edit(move || {
            if let Some(Item::Playlist(p)) = a.current_detail() {
                a.state.borrow_mut().editing = Some((p, a.ctx.lib.playlists[p].songs.clone()));
                a.ui().global::<DetailState>().set_editing(true);
                a.load_detail(Item::Playlist(p));
            }
        });
        let a = self.clone();
        ds.on_menu_action(move |action| {
            if let Some(item) = a.current_detail() {
                if action == "menu" {
                    a.open_menu(MenuTarget::Detail(item));
                } else {
                    a.menu_action(MenuTarget::Detail(item), &action);
                }
            }
        });
        let a = self.clone();
        ds.on_save_edit(move || {
            a.state.borrow_mut().editing = None;
            a.ui().global::<DetailState>().set_editing(false);
            if let Some(item) = a.current_detail() {
                a.load_detail(item);
            }
            a.snackbar("lng_playlist_renamed");
        });
        let a = self.clone();
        ds.on_cancel_edit(move || {
            a.state.borrow_mut().editing = None;
            a.ui().global::<DetailState>().set_editing(false);
            if let Some(item) = a.current_detail() {
                a.load_detail(item);
            }
        });
        let a = self.clone();
        ds.on_move_row(move |from, to| {
            // Rows include the edit header at index 0.
            if let Some((p, songs)) = a.state.borrow_mut().editing.as_mut() {
                let (f, t) = ((from - 1).max(0) as usize, (to - 1).max(0) as usize);
                if f < songs.len() && t < songs.len() {
                    let s = songs.remove(f);
                    songs.insert(t, s);
                }
                let _ = p;
            }
            if let Some(item) = a.current_detail() {
                a.load_detail(item);
            }
        });
        let a = self.clone();
        ds.on_remove_row(move |i| {
            if let Some((_, songs)) = a.state.borrow_mut().editing.as_mut() {
                let i = (i - 1).max(0) as usize;
                if i < songs.len() {
                    songs.remove(i);
                }
            }
            if let Some(item) = a.current_detail() {
                a.load_detail(item);
            }
        });
        let a = self.clone();
        ds.on_popup_text(move |i| {
            let mode = a.state.borrow().detail_sort.0;
            a.popup_text(&a.detail, i.max(0) as usize, mode)
        });
    }

    fn detail_item_by_id(&self, id: i32) -> Option<Item> {
        untag_id(id)
    }

    fn detail_songs(&self) -> Vec<usize> {
        self.detail
            .specs()
            .into_iter()
            .filter_map(|r| match r {
                RowSpec::Item(Item::Song(s)) | RowSpec::AlbumSong(s) | RowSpec::EditableSong(s) => Some(s),
                _ => None,
            })
            .collect()
    }

    // -----------------------------------------------------------------------------------------
    // Search

    fn wire_search(self: &Rc<Self>) {
        let ui = self.ui();
        let ss = ui.global::<SearchState>();
        let a = self.clone();
        ss.on_query_changed(move |q| {
            a.state.borrow_mut().search_query = q.to_string();
            a.update_search();
        });
        let a = self.clone();
        ss.on_filter_changed(move |f| {
            a.state.borrow_mut().search_filter = f;
            a.update_search();
        });
        let a = self.clone();
        ss.on_item_clicked(move |id| {
            if let Some(item) = a.search_item_by_id(id) {
                if !a.ctx.selection.borrow().is_empty() {
                    a.toggle_select(item);
                } else if let Item::Song(s) = item {
                    let all: Vec<usize> = (0..a.ctx.lib.songs.len()).collect();
                    a.play(all, s, false, String::new());
                } else {
                    a.show_item(item);
                }
            }
        });
        let a = self.clone();
        ss.on_item_long_pressed(move |id| {
            if let Some(item) = a.search_item_by_id(id) {
                a.toggle_select(item);
            }
        });
        let a = self.clone();
        ss.on_item_menu(move |id| {
            if let Some(item) = a.search_item_by_id(id) {
                let kind = if matches!(item, Item::Song(_)) { "song" } else if matches!(item, Item::Playlist(_)) { "playlist" } else if matches!(item, Item::Album(_)) { "album" } else { "parent" };
                a.open_item_menu(item, kind);
            }
        });
    }

    fn search_item_by_id(&self, id: i32) -> Option<Item> {
        untag_id(id)
    }

    pub fn update_search(&self) {
        let (q, f) = {
            let st = self.state.borrow();
            (st.search_query.to_lowercase(), st.search_filter)
        };
        let lib = &self.ctx.lib;
        let mut rows = Vec::new();
        if !q.trim().is_empty() {
            let m = |s: &str| s.to_lowercase().contains(q.trim());
            let mut group = |key: &'static str, ty: SearchFilter, items: Vec<Item>| {
                if (f == SearchFilter::All || f == ty) && !items.is_empty() {
                    if !rows.is_empty() {
                        rows.push(RowSpec::Divider);
                    }
                    rows.push(RowSpec::Header(key));
                    rows.extend(items.into_iter().map(RowSpec::Item));
                }
            };
            group("lbl_artists", SearchFilter::Artists, (0..lib.artists.len()).filter(|a| !lib.artists[*a].songs.is_empty() && m(&lib.artists[*a].name)).map(Item::Artist).collect());
            group("lbl_albums", SearchFilter::Albums, (0..lib.albums.len()).filter(|a| m(&lib.albums[*a].name)).map(Item::Album).collect());
            group("lbl_genres", SearchFilter::Genres, (0..lib.genres.len()).filter(|g| m(&lib.genres[*g].name)).map(Item::Genre).collect());
            group("lbl_playlists", SearchFilter::Playlists, (0..lib.playlists.len()).filter(|p| m(&lib.playlists[*p].name)).map(Item::Playlist).collect());
            group("lbl_songs", SearchFilter::Songs, (0..lib.songs.len()).filter(|s| m(&lib.songs[*s].name)).map(Item::Song).collect());
        }
        self.search.set(rows);
    }

    // -----------------------------------------------------------------------------------------
    // Playback

    pub fn play(&self, songs: Vec<usize>, index: usize, shuffle: bool, parent: String) {
        if songs.is_empty() {
            return;
        }
        let mut queue = songs;
        let mut index = index.min(queue.len() - 1);
        if shuffle {
            let first = queue[if index == 0 { 0 } else { index }];
            // Deterministic shuffle.
            let mut seed = 0x2545F4914F6CDD1Du64 ^ queue.len() as u64;
            for i in (1..queue.len()).rev() {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                queue.swap(i, (seed % (i as u64 + 1)) as usize);
            }
            let _ = first;
            index = 0;
        }
        {
            let mut st = self.state.borrow_mut();
            st.queue = queue;
            st.qindex = index;
            st.pos_ms = 0;
            st.playing = true;
            st.shuffled = shuffle;
            st.parent_name = parent;
        }
        self.sync_playback(true);
    }

    fn queue_songs(&self, songs: Vec<usize>, next: bool) {
        if songs.is_empty() {
            return;
        }
        let empty = self.state.borrow().queue.is_empty();
        if empty {
            self.play(songs, 0, false, String::new());
            return;
        }
        {
            let mut st = self.state.borrow_mut();
            let at = if next { st.qindex + 1 } else { st.queue.len() };
            for (k, s) in songs.into_iter().enumerate() {
                st.queue.insert(at + k, s);
            }
        }
        self.sync_playback(true);
        self.snackbar(if next { "lng_play_next" } else { "lng_queue_added" });
    }

    /// Pushes the playback state to the UI. `full` also rebuilds the queue and covers.
    pub fn sync_playback(&self, full: bool) {
        let ui = self.ui();
        let lib = &self.ctx.lib;
        let st = self.state.borrow();
        let ps = ui.global::<PlaybackState>();
        let Some(&song) = st.queue.get(st.qindex) else {
            ps.set_has_song(false);
            ui.global::<Nav>().set_sheet_visible(false);
            return;
        };
        let s = &lib.songs[song];
        let dur_ds = (s.duration_ms / 100) as i32;
        ps.set_position_ds((st.pos_ms / 100) as i32);
        ps.set_duration_ds(dur_ds);
        ps.set_position_text(support::format_duration_ms(st.pos_ms).into());
        ps.set_playing(st.playing);
        if !full {
            return;
        }
        ps.set_has_song(true);
        ui.global::<Nav>().set_sheet_visible(true);
        ps.set_title(s.name.as_str().into());
        ps.set_artist(lib.artist_names(&s.artists).into());
        ps.set_album(lib.albums[s.album].name.as_str().into());
        ps.set_parent_name(st.parent_name.as_str().into());
        ps.set_duration_text(support::format_duration_ms(s.duration_ms).into());
        ps.set_cover(self.ctx.covers.large(lib.song_cover_seed(song)));
        let prev = st.qindex.checked_sub(1).and_then(|i| st.queue.get(i));
        let next = st.queue.get(st.qindex + 1);
        ps.set_has_prev(prev.is_some());
        ps.set_has_next(next.is_some());
        ps.set_prev_cover(prev.map(|p| self.ctx.covers.large(lib.song_cover_seed(*p))).unwrap_or_default());
        ps.set_next_cover(next.map(|p| self.ctx.covers.large(lib.song_cover_seed(*p))).unwrap_or_default());
        ps.set_repeat(st.repeat);
        ps.set_shuffled(st.shuffled);
        let lock = &st;
        let _ = lock;
        self.ctx.current_song.set(Some(song));
        let queue_rows: Vec<RowSpec> = st.queue.iter().map(|s| RowSpec::EditableSong(*s)).collect();
        let qi = st.qindex;
        drop(st);
        self.queue.set(queue_rows);
        ui.global::<QueueState>().set_current_index(qi as i32);
        self.refresh_rows();
        // Lockscreen data (shared through PlaybackState + LockscreenState in its own window).
    }

    fn tick(&self, ms: u64) {
        let advance = {
            let mut st = self.state.borrow_mut();
            if !st.playing || st.queue.is_empty() {
                return;
            }
            st.pos_ms += ms;
            let dur = self.ctx.lib.songs[st.queue[st.qindex]].duration_ms;
            st.pos_ms >= dur
        };
        if advance {
            self.skip(1);
        } else {
            self.sync_playback(false);
        }
    }

    fn skip(&self, delta: i32) {
        {
            let mut st = self.state.borrow_mut();
            if st.queue.is_empty() {
                return;
            }
            // Back past 5 s, or forward with repeat-one, restarts the song.
            if (delta < 0 && st.pos_ms > 5000) || (st.repeat == RepeatMode::Track && delta > 0 && st.pos_ms > 0) {
                st.pos_ms = 0;
            } else {
                let n = st.queue.len() as i32;
                let mut i = st.qindex as i32 + delta;
                if i >= n {
                    i = if st.repeat == RepeatMode::All { 0 } else { n - 1 };
                    if st.repeat == RepeatMode::None {
                        st.playing = false;
                    }
                }
                st.qindex = i.max(0) as usize;
                st.pos_ms = 0;
            }
        }
        self.sync_playback(true);
    }

    fn wire_playback(self: &Rc<Self>) {
        let ui = self.ui();
        let ps = ui.global::<PlaybackState>();
        let a = self.clone();
        ps.on_play_pause(move || {
            {
                let mut st = a.state.borrow_mut();
                st.playing = !st.playing;
            }
            a.sync_playback(false);
            a.ui().global::<PlaybackState>().set_playing(a.state.borrow().playing);
        });
        let a = self.clone();
        ps.on_next(move || a.skip(1));
        let a = self.clone();
        ps.on_prev(move || a.skip(-1));
        let a = self.clone();
        ps.on_swipe_next(move || a.skip(1));
        let a = self.clone();
        ps.on_swipe_prev(move || {
            a.state.borrow_mut().pos_ms = 0;
            a.skip(-1)
        });
        let a = self.clone();
        ps.on_toggle_repeat(move || {
            {
                let mut st = a.state.borrow_mut();
                st.repeat = match st.repeat {
                    RepeatMode::None => RepeatMode::All,
                    RepeatMode::All => RepeatMode::Track,
                    RepeatMode::Track => RepeatMode::None,
                };
            }
            a.ui().global::<PlaybackState>().set_repeat(a.state.borrow().repeat);
        });
        let a = self.clone();
        ps.on_toggle_shuffle(move || {
            let shuffled = !a.state.borrow().shuffled;
            a.state.borrow_mut().shuffled = shuffled;
            a.ui().global::<PlaybackState>().set_shuffled(shuffled);
        });
        let a = self.clone();
        ps.on_seek(move |ds| {
            a.state.borrow_mut().pos_ms = (ds.max(0) as u64) * 100;
            a.sync_playback(false);
        });
        ps.on_format_ds(|ds| support::format_duration_ds(ds as i64).into());
        let a = self.clone();
        ps.on_step(move |secs| {
            {
                let mut st = a.state.borrow_mut();
                st.pos_ms = (st.pos_ms as i64 + secs as i64 * 1000).max(0) as u64;
            }
            a.sync_playback(false);
        });
        let a = self.clone();
        ps.on_open_equalizer(move || a.snackbar("err_no_app"));
        let a = self.clone();
        ps.on_open_menu(move || a.open_menu(MenuTarget::Playback));
        let a = self.clone();
        ps.on_show_artist(move || {
            if let Some(s) = a.ctx.current_song.get() {
                let artists = a.ctx.lib.songs[s].artists.clone();
                a.pick_artist(artists, false);
            }
        });
        let a = self.clone();
        ps.on_show_album(move || {
            if let Some(s) = a.ctx.current_song.get() {
                a.show_item(Item::Album(a.ctx.lib.songs[s].album));
            }
        });
        let qs = ui.global::<QueueState>();
        let a = self.clone();
        qs.on_item_clicked(move |i| {
            {
                let mut st = a.state.borrow_mut();
                st.qindex = (i.max(0) as usize).min(st.queue.len().saturating_sub(1));
                st.pos_ms = 0;
                st.playing = true;
            }
            a.sync_playback(true);
        });
        let a = self.clone();
        qs.on_move_row(move |from, to| {
            {
                let mut st = a.state.borrow_mut();
                let (f, t) = (from as usize, to as usize);
                if f < st.queue.len() && t < st.queue.len() {
                    let s = st.queue.remove(f);
                    st.queue.insert(t, s);
                    if st.qindex == f {
                        st.qindex = t;
                    } else if f < st.qindex && t >= st.qindex {
                        st.qindex -= 1;
                    } else if f > st.qindex && t <= st.qindex {
                        st.qindex += 1;
                    }
                }
            }
            a.sync_playback(true);
        });
        let a = self.clone();
        qs.on_remove_row(move |i| {
            {
                let mut st = a.state.borrow_mut();
                let i = i as usize;
                if i < st.queue.len() && st.queue.len() > 1 {
                    st.queue.remove(i);
                    if i < st.qindex {
                        st.qindex -= 1;
                    }
                    st.qindex = st.qindex.min(st.queue.len() - 1);
                }
            }
            a.sync_playback(true);
        });
    }

    // -----------------------------------------------------------------------------------------
    // Menus

    fn menu_items(&self, keys: &[(&str, &str)]) -> Vec<MenuItem> {
        use crate::view::icons;
        keys.iter()
            .map(|(action, label)| {
                let icon = match *action {
                    "play" => &icons::PLAY_24,
                    "shuffle" => &icons::SHUFFLE_OFF_24,
                    "detail" => &icons::DETAILS_24,
                    "play_next" => &icons::PLAY_NEXT_24,
                    "queue_add" => &icons::QUEUE_ADD_24,
                    "playlist_add" => &icons::PLAYLIST_ADD_24,
                    "artist_details" => &icons::ARTIST_24,
                    "album_details" => &icons::ALBUM_24,
                    "share" => &icons::SHARE_24,
                    "rename" => &icons::EDIT_24,
                    "import" => &icons::IMPORT_24,
                    "export" => &icons::SAVE_24,
                    "delete" => &icons::DELETE_24,
                    _ => <&Icon>::default(),
                };
                MenuItem { action: (*action).into(), label_key: (*label).into(), icon, enabled: true }
            })
            .collect()
    }

    fn menu_spec(kind: &str) -> &'static [(&'static str, &'static str)] {
        const P: (&str, &str) = ("play", "lbl_play");
        const S: (&str, &str) = ("shuffle", "lbl_shuffle");
        const PD: (&str, &str) = ("detail", "lbl_parent_detail");
        const SD: (&str, &str) = ("detail", "lbl_song_detail");
        const PN: (&str, &str) = ("play_next", "lbl_play_next");
        const QA: (&str, &str) = ("queue_add", "lbl_queue_add");
        const PA: (&str, &str) = ("playlist_add", "lbl_playlist_add");
        const AR: (&str, &str) = ("artist_details", "lbl_artist_details");
        const AL: (&str, &str) = ("album_details", "lbl_album_details");
        const SH: (&str, &str) = ("share", "lbl_share");
        const RN: (&str, &str) = ("rename", "lbl_rename");
        const IM: (&str, &str) = ("import", "lbl_import");
        const EX: (&str, &str) = ("export", "lbl_export");
        const DE: (&str, &str) = ("delete", "lbl_delete");
        match kind {
            "album" => &[P, S, PD, PN, QA, PA, AR, SH],
            "album_song" => &[P, S, PN, QA, PA, AR, SD, SH],
            "artist_album" => &[P, S, PD, PN, QA, PA, SH],
            "artist_song" => &[P, S, PN, QA, PA, AL, SD, SH],
            "detail_album" => &[P, S, PN, QA, PA, AR, SH],
            "detail_parent" => &[P, S, PN, QA, PA, SH],
            "detail_playlist" => &[P, S, PN, QA, RN, DE, SH],
            "parent" => &[P, S, PD, PN, QA, PA, SH],
            "playback_song" => &[PA, AR, AL, SD, SH],
            "playlist" => &[P, S, PD, PN, QA, RN, IM, EX, DE, SH],
            "playlist_song" => &[P, S, PN, QA, PA, AR, AL, SD, SH],
            "selection" => &[P, S, PN, QA, PA, SH],
            _ => &[P, S, PN, QA, PA, AR, AL, SD, SH],
        }
    }

    pub fn open_item_menu(&self, item: Item, kind: &'static str) {
        self.open_menu(MenuTarget::Item(item, kind));
    }

    fn open_menu(&self, target: MenuTarget) {
        let ui = self.ui();
        let ms = ui.global::<MenuState>();
        let (item, kind): (Option<Item>, &str) = match target {
            MenuTarget::Item(i, k) => (Some(i), k),
            MenuTarget::Detail(i) => (
                Some(i),
                match i {
                    Item::Album(_) => "detail_album",
                    Item::Playlist(_) => "detail_playlist",
                    _ => "detail_parent",
                },
            ),
            MenuTarget::Playback => (self.ctx.current_song.get().map(Item::Song), "playback_song"),
            MenuTarget::Selection => (None, "selection"),
        };
        let row = match item {
            Some(i) => self.ctx.build_row(&RowSpec::Item(i)),
            None => ListRow {
                title: format!("{}", self.ctx.selection.borrow().len()).into(),
                title_key: "lbl_selection".into(),
                ..Default::default()
            },
        };
        let type_key = match item {
            Some(Item::Song(_)) => "lbl_song",
            Some(Item::Album(a)) => self.ctx.lib.albums[a].type_key,
            Some(Item::Artist(_)) => "lbl_artist",
            Some(Item::Genre(_)) => "lbl_genre",
            Some(Item::Playlist(_)) => "lbl_playlist",
            None => "lbl_selection",
        };
        ms.set_type_key(type_key.into());
        ms.set_item(row);
        ms.set_items(ModelRc::new(VecModel::from(self.menu_items(Self::menu_spec(kind)))));
        self.state.borrow_mut().menu_target = Some(target);
        ui.global::<Nav>().set_dialog(DialogKind::Menu);
    }

    fn menu_action(&self, target: MenuTarget, action: &str) {
        let item = match target {
            MenuTarget::Item(i, _) | MenuTarget::Detail(i) => Some(i),
            MenuTarget::Playback => self.ctx.current_song.get().map(Item::Song),
            MenuTarget::Selection => None,
        };
        let songs = match item {
            Some(i) => self.songs_of(i),
            None => self.selection_songs(),
        };
        if matches!(target, MenuTarget::Selection) && action != "playlist_add" {
            self.clear_selection();
        }
        let lib = &self.ctx.lib;
        match action {
            "play" => {
                let name = item.filter(|i| !matches!(i, Item::Song(_))).map(|i| self.item_name(i)).unwrap_or_default();
                self.play(songs, 0, false, name)
            }
            "shuffle" => {
                let name = item.filter(|i| !matches!(i, Item::Song(_))).map(|i| self.item_name(i)).unwrap_or_default();
                self.play(songs, 0, true, name)
            }
            "play_next" => self.queue_songs(songs, true),
            "queue_add" => self.queue_songs(songs, false),
            "playlist_add" => {
                if matches!(target, MenuTarget::Selection) {
                    self.clear_selection();
                }
                self.open_add_to_playlist(songs)
            }
            "artist_details" => match item {
                Some(Item::Song(s)) => self.pick_artist(lib.songs[s].artists.clone(), false),
                Some(Item::Album(a)) => self.pick_artist(lib.albums[a].artists.clone(), false),
                _ => {}
            },
            "album_details" => {
                if let Some(Item::Song(s)) = item {
                    self.show_item(Item::Album(lib.songs[s].album));
                }
            }
            "detail" => match item {
                Some(Item::Song(s)) => self.open_song_detail(s),
                Some(i) => self.show_item(i),
                None => {}
            },
            "rename" => {
                if let Some(Item::Playlist(p)) = item {
                    self.open_playlist_name(Some(p), vec![]);
                }
            }
            "delete" => {
                if let Some(Item::Playlist(p)) = item {
                    let ui = self.ui();
                    ui.global::<PlaylistDialogState>().set_playlist_name(lib.playlists[p].name.as_str().into());
                    self.state.borrow_mut().rename_target = Some(p);
                    ui.global::<Nav>().set_dialog(DialogKind::DeletePlaylist);
                }
            }
            "export" => {
                if let Some(Item::Playlist(p)) = item {
                    self.state.borrow_mut().rename_target = Some(p);
                    self.ui().global::<Nav>().set_dialog(DialogKind::ExportPlaylist);
                }
            }
            "import" => self.snackbar("lng_playlist_imported"),
            "share" => self.snackbar("err_no_app"),
            _ => {}
        }
    }

    /// Opens an artist directly, or the artist picker when there are several.
    fn pick_artist(&self, artists: Vec<usize>, play: bool) {
        let _ = play;
        if artists.len() == 1 {
            self.show_item(Item::Artist(artists[0]));
            return;
        }
        let ui = self.ui();
        let pd = ui.global::<PlaylistDialogState>();
        pd.set_picker_title_key("lbl_artists".into());
        self.choices.set(artists.into_iter().map(|a| RowSpec::Item(Item::Artist(a))).collect());
        ui.global::<Nav>().set_dialog(DialogKind::MusicChoices);
    }

    pub fn open_song_detail(&self, s: usize) {
        let lib = &self.ctx.lib;
        let song = &lib.songs[s];
        let props = vec![
            PropertyRow { name_key: "lbl_name".into(), value: song.name.as_str().into() },
            PropertyRow { name_key: "lbl_album".into(), value: lib.albums[song.album].name.as_str().into() },
            PropertyRow { name_key: "lbl_artist".into(), value: lib.artist_names(&song.artists).into() },
            PropertyRow { name_key: "lbl_genre".into(), value: song.genres.iter().map(|g| lib.genres[*g].name.as_str()).collect::<Vec<_>>().join(", ").into() },
            PropertyRow { name_key: "lbl_date".into(), value: lib.albums[song.album].year.map(|y| y.to_string()).unwrap_or("-".into()).into() },
            PropertyRow { name_key: "lbl_track".into(), value: song.track.to_string().into() },
            PropertyRow { name_key: "lbl_disc".into(), value: song.disc.to_string().into() },
            PropertyRow { name_key: "lbl_path".into(), value: format!("/storage/emulated/0/{}", song.path).into() },
            PropertyRow { name_key: "lbl_format".into(), value: song.codec_key.into() },
            PropertyRow { name_key: "lbl_size".into(), value: support::format_size(song.size).into() },
            PropertyRow { name_key: "lbl_duration".into(), value: support::format_duration_ms(song.duration_ms).into() },
            PropertyRow { name_key: "lbl_bitrate".into(), value: format!("{} kbps", song.bitrate_kbps).into() },
            PropertyRow { name_key: "lbl_sample_rate".into(), value: format!("{} Hz", song.sample_rate).into() },
        ];
        let ui = self.ui();
        ui.global::<SongDetailState>().set_properties(ModelRc::new(VecModel::from(props)));
        ui.global::<Nav>().set_dialog(DialogKind::SongDetail);
    }

    // -----------------------------------------------------------------------------------------
    // Dialogs

    fn open_sort(&self, target: SortTarget) {
        let ui = self.ui();
        let (modes, (mode, asc)): (&[(&str, i32)], (i32, bool)) = match target {
            SortTarget::Home(i) => (sort_modes(HOME_KINDS[i]), self.state.borrow().home_sort[i]),
            SortTarget::Detail => match self.current_detail() {
                Some(Item::Album(_)) => (&[("lbl_disc", M_TRACK), ("lbl_name", M_NAME)][..], self.state.borrow().detail_sort),
                _ => (&[("lbl_name", M_NAME), ("lbl_album", M_ALBUM), ("lbl_date", M_DATE), ("lbl_duration", M_DURATION)][..], self.state.borrow().detail_sort),
            },
        };
        let ss = ui.global::<SortState>();
        ss.set_modes(ModelRc::new(VecModel::from(
            modes.iter().map(|(k, id)| SortOption { key: (*k).into(), id: *id }).collect::<Vec<_>>(),
        )));
        ss.set_selected_mode(mode);
        ss.set_direction(if asc { 0 } else { 1 });
        self.state.borrow_mut().sort_target = target;
        ui.global::<Nav>().set_dialog(DialogKind::Sort);
    }

    fn open_add_to_playlist(&self, songs: Vec<usize>) {
        let ui = self.ui();
        self.state.borrow_mut().pending_add = songs;
        self.choices.set((0..self.ctx.lib.playlists.len()).map(|p| RowSpec::Item(Item::Playlist(p))).collect());
        ui.global::<Nav>().set_dialog(DialogKind::AddToPlaylist);
    }

    pub fn open_playlist_name(&self, rename: Option<usize>, songs: Vec<usize>) {
        let ui = self.ui();
        let pd = ui.global::<PlaylistDialogState>();
        pd.set_renaming(rename.is_some());
        let n = self.ctx.lib.playlists.len() + 1;
        let placeholder: SharedString = format!("Playlist {n}").into();
        pd.set_name(rename.map(|p| self.ctx.lib.playlists[p].name.as_str().into()).unwrap_or_default());
        pd.set_placeholder(placeholder);
        pd.set_name_valid(true);
        self.state.borrow_mut().rename_target = rename;
        if !songs.is_empty() {
            self.state.borrow_mut().pending_add = songs;
        }
        ui.global::<Nav>().set_dialog(DialogKind::PlaylistName);
    }

    fn wire_dialogs(self: &Rc<Self>) {
        let ui = self.ui();
        let ms = ui.global::<MenuState>();
        let a = self.clone();
        ms.on_action(move |action| {
            let target = a.state.borrow_mut().menu_target.take();
            if let Some(t) = target {
                a.menu_action(t, &action);
            }
        });
        let ss = ui.global::<SortState>();
        let a = self.clone();
        ss.on_apply(move |mode, dir| {
            let target = a.state.borrow().sort_target;
            match target {
                SortTarget::Home(i) => {
                    a.state.borrow_mut().home_sort[i] = (mode, dir != 1);
                    let items = a.sorted_items(HOME_KINDS[i], mode, dir != 1);
                    a.home[i].set(items.into_iter().map(RowSpec::Item).collect());
                }
                SortTarget::Detail => {
                    a.state.borrow_mut().detail_sort = (mode, dir != 1);
                    if let Some(item) = a.current_detail() {
                        a.load_detail(item);
                    }
                }
            }
        });
        let pd = ui.global::<PlaylistDialogState>();
        let a = self.clone();
        pd.on_name_edited(move |name| {
            let lib = &a.ctx.lib;
            let valid = !lib.playlists.iter().any(|p| p.name == name.as_str());
            a.ui().global::<PlaylistDialogState>().set_name_valid(valid);
        });
        let a = self.clone();
        pd.on_confirm_name(move |_| {
            let renaming = a.state.borrow().rename_target.is_some();
            let ui = a.ui();
            ui.global::<Nav>().set_dialog(DialogKind::None);
            a.snackbar(if renaming { "lng_playlist_renamed" } else { "lng_playlist_created" });
        });
        let a = self.clone();
        pd.on_confirm_delete(move || {
            a.ui().global::<Nav>().set_dialog(DialogKind::None);
            a.snackbar("lng_playlist_deleted");
        });
        let a = self.clone();
        pd.on_confirm_export(move |_, _| {
            a.ui().global::<Nav>().set_dialog(DialogKind::None);
            a.snackbar("lng_playlist_exported");
        });
        let a = self.clone();
        pd.on_choose(move |id| {
            let ui = a.ui();
            let dialog = ui.global::<Nav>().get_dialog();
            ui.global::<Nav>().set_dialog(DialogKind::None);
            if dialog == DialogKind::AddToPlaylist {
                a.snackbar("lng_playlist_added");
            } else {
                a.show_item(Item::Artist(id.max(0) as usize));
            }
        });
        let a = self.clone();
        pd.on_new_playlist(move || {
            let songs = std::mem::take(&mut a.state.borrow_mut().pending_add);
            a.open_playlist_name(None, songs);
        });
        let es = ui.global::<ErrorState>();
        let a = self.clone();
        es.on_copy(move || a.snackbar("lbl_copied"));
        let a = self.clone();
        es.on_report(move || a.snackbar("err_no_app"));
        let a = self.clone();
        es.on_retry(move || a.ui().global::<Nav>().set_dialog(DialogKind::None));
        let sb = ui.global::<Snackbar>();
        sb.on_action(|| {});
    }

    /// Shows a snackbar with a string resource in the current language.
    pub fn snackbar(&self, key: &str) {
        let ui = self.ui();
        let text = crate::i18n::tr(key);
        let sb = ui.global::<Snackbar>();
        sb.set_message(text);
        sb.set_serial(sb.get_serial() + 1);
    }

    // -----------------------------------------------------------------------------------------
    // Settings

    fn wire_settings(self: &Rc<Self>) {
        let ui = self.ui();
        let s = ui.global::<SettingsState>();
        let a = self.clone();
        s.on_int_changed(move |key, v| {
            match key.as_str() {
                "KEY_THEME2" => a.set_theme(|t| t.set_choice(v)),
                "auxio_accent2" => a.set_theme(|t| t.accent = v.max(0) as usize),
                "auxio_bar_action" => a.ui().global::<PlaybackState>().set_bar_action(match v {
                    1 => BarAction::Repeat,
                    2 => BarAction::Shuffle,
                    _ => BarAction::Next,
                }),
                _ => {}
            }
        });
        let a = self.clone();
        s.on_bool_changed(move |key, v| {
            if key.as_str() == "auxio_round_covers" {
                a.set_theme(|t| t.round = v);
            }
        });
        s.on_float_changed(|_, _| {});
        let a = self.clone();
        s.on_preference_clicked(move |key| match key.as_str() {
            "auxio_reindex" | "auxio_rescan" => {
                let ui = a.ui();
                let hs = ui.global::<HomeState>();
                hs.set_indexing(IndexingInfo { state: 1, current: 340, total: a.ctx.lib.songs.len() as i32, error_key: "".into() });
                let weak = a.ui.clone();
                Timer::single_shot(std::time::Duration::from_secs(2), move || {
                    if let Some(ui) = weak.upgrade() {
                        ui.global::<HomeState>().set_indexing(IndexingInfo::default());
                    }
                });
            }
            _ => {}
        });
        let a = self.clone();
        s.on_tabs_changed(move |tabs| {
            a.state.borrow_mut().tabs = tabs.iter().collect();
            a.apply_settings_to_ui();
        });
        s.on_separators_changed(|_| {});
        let a = self.clone();
        s.on_add_location(move |filtered| {
            {
                let mut st = a.state.borrow_mut();
                let list = if filtered { &mut st.filtered_locations } else { &mut st.music_locations };
                list.push(format!("/storage/emulated/0/Folder {}", list.len() + 1));
            }
            a.apply_settings_to_ui();
        });
        let a = self.clone();
        s.on_remove_location(move |filtered, i| {
            {
                let mut st = a.state.borrow_mut();
                let list = if filtered { &mut st.filtered_locations } else { &mut st.music_locations };
                if (i as usize) < list.len() {
                    list.remove(i as usize);
                }
            }
            a.apply_settings_to_ui();
        });
        s.on_grant_storage(|| {});
        s.on_list_chosen(|_| {});
        let ab = ui.global::<AboutState>();
        let a = self.clone();
        ab.on_open_link(move |_| a.snackbar("err_no_app"));
    }

    // -----------------------------------------------------------------------------------------
    // Harness helpers

    /// Starts playback of a well-known song (for screenshots) and pauses the clock.
    pub fn demo_playback(&self, playing: bool) {
        let album = &self.ctx.lib.albums[0];
        let songs = album.songs.clone();
        self.play(songs, 0, false, album.name.clone());
        {
            let mut st = self.state.borrow_mut();
            st.pos_ms = 72_000;
            st.playing = playing;
        }
        self.ticker.stop();
        self.sync_playback(true);
    }

    pub fn first_playlist_with_songs(&self) -> usize {
        self.ctx.lib.playlists.iter().position(|p| !p.songs.is_empty()).unwrap_or(0)
    }

    pub fn start_edit_playlist(&self, p: usize) {
        self.state.borrow_mut().editing = Some((p, self.ctx.lib.playlists[p].songs.clone()));
        self.ui().global::<DetailState>().set_editing(true);
        self.load_detail(Item::Playlist(p));
    }

    pub fn set_search(&self, q: &str, f: SearchFilter) {
        {
            let mut st = self.state.borrow_mut();
            st.search_query = q.into();
            st.search_filter = f;
        }
        let ui = self.ui();
        ui.global::<SearchState>().set_query(q.into());
        ui.global::<SearchState>().set_filter(f);
        self.update_search();
    }

    pub fn open_dialog_menu_for(&self, item: Item, kind: &'static str) {
        self.open_item_menu(item, kind);
    }

    pub fn open_home_sort(&self) {
        self.open_sort(SortTarget::Home(0));
    }

    pub fn open_add_to_playlist_demo(&self) {
        self.open_add_to_playlist(vec![0]);
    }

    pub fn open_delete_playlist_demo(&self, p: usize) {
        self.menu_action(MenuTarget::Item(Item::Playlist(p), "playlist"), "delete");
    }

    pub fn open_artist_picker_demo(&self) {
        let lib = &self.ctx.lib;
        let s = lib.songs.iter().position(|s| s.artists.len() > 1).unwrap_or(0);
        let artists = lib.songs[s].artists.clone();
        if artists.len() > 1 {
            self.pick_artist(artists, false);
        } else {
            let ui = self.ui();
            ui.global::<PlaylistDialogState>().set_picker_title_key("lbl_artists".into());
            self.choices.set((0..3).map(|a| RowSpec::Item(Item::Artist(a))).collect());
            ui.global::<Nav>().set_dialog(DialogKind::MusicChoices);
        }
    }

    pub fn select_demo(&self, items: &[Item]) {
        for i in items {
            self.toggle_select(*i);
        }
    }

    pub fn reset_to_home(&self) {
        let ui = self.ui();
        {
            let mut st = self.state.borrow_mut();
            st.nav.truncate(1);
            st.editing = None;
        }
        self.clear_selection();
        let nav = ui.global::<Nav>();
        nav.set_dialog(DialogKind::None);
        nav.set_screen(Screen::Home);
        nav.set_sheet_expansion(0.0);
        nav.set_queue_expansion(0.0);
        nav.set_can_go_back(false);
        ui.global::<DetailState>().set_editing(false);
        ui.set_speed_dial_open(false);
    }
}

fn list_type(list: ListId) -> MusicType {
    match list {
        ListId::HomeAlbums => MusicType::Album,
        ListId::HomeArtists => MusicType::Artist,
        ListId::HomeGenres => MusicType::Genre,
        ListId::HomePlaylists => MusicType::Playlist,
        _ => MusicType::Song,
    }
}

fn list_menu_kind(list: ListId) -> &'static str {
    match list {
        ListId::HomeAlbums => "album",
        ListId::HomeArtists | ListId::HomeGenres => "parent",
        ListId::HomePlaylists => "playlist",
        _ => "song",
    }
}

fn list_home_index(list: ListId) -> usize {
    match list {
        ListId::HomeAlbums => 1,
        ListId::HomeArtists => 2,
        ListId::HomeGenres => 3,
        ListId::HomePlaylists => 4,
        _ => 0,
    }
}

/// Id tagging for lists that mix item types.
pub const TAG: i32 = 1_000_000;

pub fn tag_id(t: MusicType, id: i32) -> i32 {
    let ti = match t {
        MusicType::Song => 0,
        MusicType::Album => 1,
        MusicType::Artist => 2,
        MusicType::Genre => 3,
        MusicType::Playlist => 4,
    };
    ti * TAG + id
}

pub fn untag_id(tagged: i32) -> Option<Item> {
    let ty = [MusicType::Song, MusicType::Album, MusicType::Artist, MusicType::Genre, MusicType::Playlist]
        .get((tagged / TAG) as usize)?;
    Some(Item::from(*ty, tagged % TAG))
}

impl MockApp {
    /// Copies the playback state into a lockscreen window (each window has its own globals).
    pub fn fill_lockscreen(&self, w: &LockscreenWindow) {
        let ui = self.ui();
        let src = ui.global::<PlaybackState>();
        let dst = w.global::<PlaybackState>();
        dst.set_has_song(src.get_has_song());
        dst.set_title(src.get_title());
        dst.set_artist(src.get_artist());
        dst.set_album(src.get_album());
        dst.set_cover(src.get_cover());
        dst.set_playing(src.get_playing());
        dst.set_position_ds(src.get_position_ds());
        dst.set_duration_ds(src.get_duration_ds());
        dst.set_position_text(src.get_position_text());
        dst.set_duration_text(src.get_duration_text());
        dst.on_format_ds(|ds| support::format_duration_ds(ds as i64).into());
        let theme = ThemeConfig { mode: ThemeMode::Dark, black: true, ..self.state.borrow().theme.clone() };
        support::apply_theme(w, &theme);
        let ls = w.global::<LockscreenState>();
        ls.set_time("9:41".into());
        ls.set_date("Wed Dec 16, 2026".into());
        if let Some(s) = self.ctx.current_song.get() {
            ls.set_backdrop(self.ctx.covers.backdrop(self.ctx.lib.song_cover_seed(s)));
        }
    }
}
