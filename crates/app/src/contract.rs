//! THE UI CONTRACT: every struct, enum and state group ("global") the binding layer drives. See
//! UI_CONTRACT.md.
//!
//! Conventions:
//! - Properties are plain values. Setting one to something new asks for a new frame; the views
//!   read them again for every frame. Nothing observes a single property.
//! - Callbacks are UI -> binding layer events, implemented with `global::<X>().on_*`.
//! - Every music row carries a stable `id` issued by the core (an index into its music tables);
//!   events refer to rows by that id (never by row position, which changes with sorting/filtering).
//! - Text that comes from the music library (names, paths) is passed through as-is; every other
//!   string is a string-resource key (Android `res/values/strings.xml` names) translated in the
//!   views (`Cx::tr`), so all translations of the original app apply.

// Callbacks that return nothing are declared with `-> ()` like all others.
#![allow(clippy::unused_unit)]

use std::cell::RefCell;
use std::rc::Rc;

use coverture_ui::{Color, Icon, Image, ModelRc, SharedString};

/// Declares state groups. Each property gets a getter and a setter, each callback an `on_*`
/// (install the handler) and an `invoke_*` (call it; without a handler: the default value).
macro_rules! globals {
    ($($(#[$doc:meta])* $name:ident {
        $($(#[$idoc:meta])* $kind:ident $id:ident $a:ident $b:ident $(($($arg:ident: $aty:ty),*) -> $ret:ty)? $(: $ty:ty = $def:expr)?;)*
    })*) => { $(
        $(#[$doc])*
        pub struct $name { $(pub(crate) $id: globals!(@field $(($($aty),*) -> $ret)? $(: $ty)?),)* }
        impl Default for $name {
            fn default() -> Self { $name { $($id: globals!(@init $(($($aty),*))? $(= $def)?),)* } }
        }
        impl $name { $(globals!{@fns [$(#[$idoc])*] $id $a $b $(($($arg: $aty),*) -> $ret)? $(: $ty)?})* }
    )* };
    (@field ($($aty:ty),*) -> $ret:ty) => { RefCell<Option<Rc<dyn Fn($($aty),*) -> $ret>>> };
    (@field : $ty:ty) => { RefCell<$ty> };
    (@init ($($aty:ty),*)) => { RefCell::new(None) };
    (@init = $def:expr) => { RefCell::new($def) };
    (@fns [$($doc:tt)*] $id:ident $on:ident $invoke:ident($($arg:ident: $aty:ty),*) -> $ret:ty) => {
        $($doc)*
        pub fn $on(&self, f: impl Fn($($aty),*) -> $ret + 'static) {
            *self.$id.borrow_mut() = Some(Rc::new(f));
        }
        pub fn $invoke(&self $(, $arg: $aty)*) -> $ret {
            // Cloned out first: the handler may replace itself or set any state.
            let f = self.$id.borrow().clone();
            match f { Some(f) => f($($arg),*), None => Default::default() }
        }
    };
    (@fns [$($doc:tt)*] $id:ident $get:ident $set:ident : $ty:ty) => {
        $($doc)*
        pub fn $get(&self) -> $ty { self.$id.borrow().clone() }
        pub fn $set(&self, v: $ty) {
            if *self.$id.borrow() != v {
                // The old value is dropped after the borrow ends.
                let _old = self.$id.replace(v);
                coverture_ui::mark_dirty();
            }
        }
    };
}
pub(crate) use globals;

/// Kinds of music items (org.oxycblt.musikr.Music subclasses).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum MusicType {
    #[default]
    Song,
    Album,
    Artist,
    Genre,
    Playlist,
}

/// Row types of every list (home, detail, search, queue, pickers).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum RowKind {
    /// item_song: cover, name, artists, menu.
    #[default]
    Song,
    /// item_parent: cover, name, info line, menu.
    Album,
    Artist,
    Genre,
    Playlist,
    /// item_album_song: track number tile, name, duration (album detail).
    AlbumSong,
    /// item_header: plain section header (`title-key` / `title`).
    Header,
    /// item_sort_header: header with a sort button.
    SortHeader,
    /// item_edit_header: header with edit + sort buttons (playlist detail).
    EditHeader,
    /// item_disc_header: disc icon, "Disc N", disc name.
    DiscHeader,
    /// item_divider.
    Divider,
    /// item_editable_song: playlist editing / queue row with drag handle and swipe-to-delete.
    EditableSong,
}

/// How a row's secondary line (or a detail header's info line) is built.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum InfoKind {
    /// Use `subtitle` verbatim (artist names, durations, …); `subtitle-key` if subtitle is empty.
    #[default]
    Text,
    /// "N albums • M songs" (artists; 0 -> def_album_count / def_song_count).
    AlbumSongCounts,
    /// "N artists • M songs" (genres).
    ArtistSongCounts,
    /// "N songs" or def_song_count (playlists).
    SongCount,
    /// "date • N songs • duration" (album detail header; `subtitle` = date, `extra` = duration).
    AlbumInfo,
    /// "N songs • duration" (playlist detail header; `extra` = duration).
    SongCountDuration,
}

/// One row of any music list. Rust provides these through a `Model` (lazy for big
/// lists: only visible rows are queried; covers can be loaded asynchronously and the row
/// re-notified with `row_changed`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ListRow {
    pub kind: RowKind,
    /// Stable core id of the item (song/album/… id), or of the header.
    pub id: i32,
    /// The item's music type (for events).
    pub r#type: MusicType,
    /// Resolved name. Empty -> use `title-key` (string resource name, e.g. "def_artist").
    pub title: SharedString,
    pub title_key: SharedString,
    pub subtitle: SharedString,
    pub subtitle_key: SharedString,
    pub info: InfoKind,
    pub count_a: i32,
    pub count_b: i32,
    /// Track number (album-song), disc number (disc-header).
    pub number: i32,
    /// Extra text (duration for album-song rows, disc name for disc headers).
    pub extra: SharedString,
    /// Cover / composite image (empty image -> placeholder icon for `type`).
    pub cover: Image,
    /// Current playback item: shows the playing indicator, primary-coloured title.
    pub active: bool,
    /// In the multi-selection: shows the check badge and the activated background.
    pub selected: bool,
    /// Disabled look (alpha 0.5), e.g. already-played queue items.
    pub dimmed: bool,
}

/// Identifies which list an event came from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ListId {
    #[default]
    HomeSongs,
    HomeAlbums,
    HomeArtists,
    HomeGenres,
    HomePlaylists,
    Detail,
    Search,
    Queue,
    Picker,
}

// ---------------------------------------------------------------------------------------------
// Navigation

/// Screens of the inner navigation graph (navigation/inner.xml).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Screen {
    #[default]
    Home,
    Search,
    Detail,
    Settings,
    SettingsUi,
    SettingsPersonalize,
    SettingsMusic,
    SettingsAudio,
    About,
}

/// Modal dialogs and sheets. Only one is shown at a time; Rust sets `Nav.dialog`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum DialogKind {
    #[default]
    None,
    /// Bottom-sheet item menu (dialog_menu.xml). Data: `MenuState`.
    Menu,
    /// Sort sheet (dialog_sort.xml). Data: `SortState`.
    Sort,
    /// New/rename playlist (dialog_playlist_name.xml). Data: `PlaylistDialogState`.
    PlaylistName,
    /// Delete playlist confirmation (dialog_delete_playlist.xml).
    DeletePlaylist,
    /// Export playlist (dialog_playlist_export.xml).
    ExportPlaylist,
    /// Add to playlist picker (dialog_music_choices.xml with "new playlist" item).
    AddToPlaylist,
    /// Artist/genre pickers for "go to artist"/"play from artist" (dialog_music_choices.xml).
    MusicChoices,
    /// Song properties (dialog_song_detail.xml). Data: `SongDetailState`.
    SongDetail,
    /// Accent picker (dialog_accent.xml).
    Accent,
    /// Theme / list preferences (IntListPreferenceDialog).
    IntList,
    /// Library tabs customization (dialog_tabs.xml).
    Tabs,
    /// Separators (dialog_separators.xml).
    Separators,
    /// Music locations (dialog_music_locations.xml).
    Locations,
    /// ReplayGain pre-amp (dialog_pre_amp.xml).
    PreAmp,
    /// Indexing error details (dialog_error_details.xml).
    ErrorDetails,
    /// Generic message dialog (lockscreen permission etc.). Data: `MessageState`.
    Message,
}

globals! {
    Nav {
        /// Current screen of the explore (inner) graph.
        prop screen get_screen set_screen: Screen = Screen::Home;
        /// +1 when the last navigation went forward, -1 when it went back (drives transitions).
        prop direction get_direction set_direction: i32 = 1;
        /// Whether back navigation is possible (shows the up arrow).
        prop can_go_back get_can_go_back set_can_go_back: bool = false;
        /// The home toolbar's overflow menu (settings, about) is open: back closes it first.
        prop overflow_open get_overflow_open set_overflow_open: bool = false;
        prop dialog get_dialog set_dialog: DialogKind = DialogKind::None;
        /// Playback sheet: 0 = collapsed (bar), 1 = expanded (panel). Animated by the UI; Rust may
        /// set it to open/close the sheet.
        prop sheet_expansion get_sheet_expansion set_sheet_expansion: f32 = 0.0;
        /// Queue sheet inside the playback panel: 0 = collapsed handle, 1 = expanded.
        prop queue_expansion get_queue_expansion set_queue_expansion: f32 = 0.0;
        /// The playback sheet is hidden when nothing is playing.
        prop sheet_visible get_sheet_visible set_sheet_visible: bool = false;
        /// The user wants to go back (system back gesture / up button). Rust pops its stack.
        call back on_back invoke_back() -> ();
        /// Navigate to a screen (settings/about/search from menus).
        call navigate on_navigate invoke_navigate(a0: Screen) -> ();
        /// Navigate to the detail screen of an item.
        call show_item on_show_item invoke_show_item(a0: MusicType, a1: i32) -> ();
        /// A dialog was dismissed by the user (scrim tap, back, cancel).
        call dismiss_dialog on_dismiss_dialog invoke_dismiss_dialog() -> ();
    }
}

globals! {
    /// Transient snackbar (Snackbar.make). Rust sets `message` and bumps `serial` to show it.
    Snackbar {
        prop message get_message set_message: SharedString = Default::default();
        prop action_label get_action_label set_action_label: SharedString = Default::default();
        prop serial get_serial set_serial: i32 = 0;
        prop length get_length set_length: i64 = 4000;
        call action on_action invoke_action() -> ();
    }
}

// ---------------------------------------------------------------------------------------------
// Home

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum HomeTabKind {
    #[default]
    Songs,
    Albums,
    Artists,
    Genres,
    Playlists,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct TabSetting {
    pub kind: HomeTabKind,
    pub visible: bool,
}

/// home/HomeViewModel + IndexerViewModel state.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct IndexingInfo {
    /// 0 = done/idle, 1 = indexing, 2 = error.
    pub state: i32,
    /// Items processed / total (total 0 = indeterminate).
    pub current: i32,
    pub total: i32,
    /// Error string key (err_*), for the error state.
    pub error_key: SharedString,
}

globals! {
    HomeState {
        /// Visible tabs in user order (set_key_home_tabs).
        prop tabs get_tabs set_tabs: ModelRc<HomeTabKind> = [HomeTabKind::Songs, HomeTabKind::Albums, HomeTabKind::Artists, HomeTabKind::Genres, HomeTabKind::Playlists].into();
        prop current_tab get_current_tab set_current_tab: i32 = 0;
        prop songs get_songs set_songs: ModelRc<ListRow> = Default::default();
        prop albums get_albums set_albums: ModelRc<ListRow> = Default::default();
        prop artists get_artists set_artists: ModelRc<ListRow> = Default::default();
        prop genres get_genres set_genres: ModelRc<ListRow> = Default::default();
        prop playlists get_playlists set_playlists: ModelRc<ListRow> = Default::default();
        prop indexing get_indexing set_indexing: IndexingInfo = Default::default();
        /// No music loaded at all (shows the "set locations" empty state).
        prop no_music get_no_music set_no_music: bool = false;
        call tab_selected on_tab_selected invoke_tab_selected(a0: i32) -> ();
        // `a1`: row id
        call item_clicked on_item_clicked invoke_item_clicked(a0: ListId, a1: i32) -> ();
        call item_long_pressed on_item_long_pressed invoke_item_long_pressed(a0: ListId, a1: i32) -> ();
        call item_menu on_item_menu invoke_item_menu(a0: ListId, a1: i32) -> ();
        call shuffle_all on_shuffle_all invoke_shuffle_all() -> ();
        call new_playlist on_new_playlist invoke_new_playlist() -> ();
        call import_playlist on_import_playlist invoke_import_playlist() -> ();
        call search on_search invoke_search() -> ();
        call sort on_sort invoke_sort() -> ();
        call open_settings on_open_settings invoke_open_settings() -> ();
        call open_about on_open_about invoke_open_about() -> ();
        call set_locations on_set_locations invoke_set_locations() -> ();
        call show_error_details on_show_error_details invoke_show_error_details() -> ();
        /// Fast-scroller popup text for row `index` of list `ListId` (first letter, year, …).
        call popup_text on_popup_text invoke_popup_text(a0: ListId, a1: i32) -> SharedString;
    }
}

globals! {
    /// Multi-selection (list/ListViewModel). Shared by home, detail and search (MultiToolbar).
    Selection {
        prop count get_count set_count: i32 = 0;
        call clear on_clear invoke_clear() -> ();
        call play_next on_play_next invoke_play_next() -> ();
        call add_to_playlist on_add_to_playlist invoke_add_to_playlist() -> ();
        /// Overflow: menu/selection.xml actions ("play", "shuffle", "queue_add", "share").
        call action on_action invoke_action(a0: SharedString) -> ();
    }
}

// ---------------------------------------------------------------------------------------------
// Detail

#[derive(Clone, Debug, Default, PartialEq)]
pub struct DetailHeader {
    pub r#type: MusicType,
    /// String key of the type label (lbl_album / lbl_ep_live / lbl_artist / lbl_genre / lbl_playlist…).
    pub type_key: SharedString,
    pub name: SharedString,
    pub name_key: SharedString,
    /// Album: artist names (clickable). Artist: genre names. Empty -> hidden.
    pub subhead: SharedString,
    pub info: InfoKind,
    pub count_a: i32,
    pub count_b: i32,
    /// album-info: date string ("" -> def_date); extra: formatted duration.
    pub date: SharedString,
    pub extra: SharedString,
    pub cover: Image,
    /// Play/shuffle enabled (artists without songs disable them).
    pub playable: bool,
}

globals! {
    DetailState {
        prop header get_header set_header: DetailHeader = Default::default();
        prop rows get_rows set_rows: ModelRc<ListRow> = Default::default();
        /// Playlist editing mode (toolbar_edit, editable rows with handles).
        prop editing get_editing set_editing: bool = false;
        call play on_play invoke_play() -> ();
        call shuffle on_shuffle invoke_shuffle() -> ();
        call subhead_clicked on_subhead_clicked invoke_subhead_clicked() -> ();
        // `a0`: row id
        call item_clicked on_item_clicked invoke_item_clicked(a0: i32) -> ();
        call item_long_pressed on_item_long_pressed invoke_item_long_pressed(a0: i32) -> ();
        call item_menu on_item_menu invoke_item_menu(a0: i32) -> ();
        // `a0`: header row id
        call header_sort on_header_sort invoke_header_sort(a0: i32) -> ();
        call header_edit on_header_edit invoke_header_edit() -> ();
        /// Toolbar overflow (menu/detail_*.xml action ids without the "action_" prefix).
        call menu_action on_menu_action invoke_menu_action(a0: SharedString) -> ();
        // Playlist editing
        call save_edit on_save_edit invoke_save_edit() -> ();
        call cancel_edit on_cancel_edit invoke_cancel_edit() -> ();
        // `a0`: from index
        // `a1`: to index
        call move_row on_move_row invoke_move_row(a0: i32, a1: i32) -> ();
        // `a0`: index
        call remove_row on_remove_row invoke_remove_row(a0: i32) -> ();
        call popup_text on_popup_text invoke_popup_text(a0: i32) -> SharedString;
    }
}

// ---------------------------------------------------------------------------------------------
// Search

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum SearchFilter {
    #[default]
    All,
    Songs,
    Albums,
    Artists,
    Genres,
    Playlists,
}

globals! {
    SearchState {
        prop query get_query set_query: SharedString = Default::default();
        prop filter get_filter set_filter: SearchFilter = SearchFilter::All;
        prop rows get_rows set_rows: ModelRc<ListRow> = Default::default();
        call query_changed on_query_changed invoke_query_changed(a0: SharedString) -> ();
        call filter_changed on_filter_changed invoke_filter_changed(a0: SearchFilter) -> ();
        call item_clicked on_item_clicked invoke_item_clicked(a0: i32) -> ();
        call item_long_pressed on_item_long_pressed invoke_item_long_pressed(a0: i32) -> ();
        call item_menu on_item_menu invoke_item_menu(a0: i32) -> ();
    }
}

// ---------------------------------------------------------------------------------------------
// Playback

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum RepeatMode {
    #[default]
    None,
    All,
    Track,
}
/// set_key_bar_action
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum BarAction {
    #[default]
    Next,
    Repeat,
    Shuffle,
}

globals! {
    PlaybackState {
        prop has_song get_has_song set_has_song: bool = false;
        prop title get_title set_title: SharedString = Default::default();
        prop artist get_artist set_artist: SharedString = Default::default();
        prop album get_album set_album: SharedString = Default::default();
        /// Parent the song is played from (playback panel subtitle); "" -> lbl_all_songs.
        prop parent_name get_parent_name set_parent_name: SharedString = Default::default();
        prop cover get_cover set_cover: Image = Default::default();
        /// Previous / next covers for the cover swiper.
        prop prev_cover get_prev_cover set_prev_cover: Image = Default::default();
        prop next_cover get_next_cover set_next_cover: Image = Default::default();
        prop has_prev get_has_prev set_has_prev: bool = false;
        prop has_next get_has_next set_has_next: bool = false;
        prop playing get_playing set_playing: bool = false;
        prop repeat get_repeat set_repeat: RepeatMode = RepeatMode::None;
        prop shuffled get_shuffled set_shuffled: bool = false;
        prop bar_action get_bar_action set_bar_action: BarAction = BarAction::Next;
        /// Position and duration in deciseconds (the original's "Ds" unit).
        prop position_ds get_position_ds set_position_ds: i32 = 0;
        prop duration_ds get_duration_ds set_duration_ds: i32 = 0;
        /// Pre-formatted times ("3:08").
        prop position_text get_position_text set_position_text: SharedString = Default::default();
        prop duration_text get_duration_text set_duration_text: SharedString = Default::default();
        /// The equalizer menu entry is available.
        prop has_equalizer get_has_equalizer set_has_equalizer: bool = true;
        call play_pause on_play_pause invoke_play_pause() -> ();
        call next on_next invoke_next() -> ();
        call prev on_prev invoke_prev() -> ();
        call toggle_repeat on_toggle_repeat invoke_toggle_repeat() -> ();
        call toggle_shuffle on_toggle_shuffle invoke_toggle_shuffle() -> ();
        // `a0`: ds
        call seek on_seek invoke_seek(a0: i32) -> ();
        /// User is dragging the seek bar (position preview). Rust returns the formatted time.
        call format_ds on_format_ds invoke_format_ds(a0: i32) -> SharedString;
        /// Seek relative (stepper overlay double tap), in seconds.
        call step on_step invoke_step(a0: i32) -> ();
        call open_equalizer on_open_equalizer invoke_open_equalizer() -> ();
        /// The more button (menu/playback_song.xml).
        call open_menu on_open_menu invoke_open_menu() -> ();
        /// Swiped the cover carousel to the previous / next song.
        call swipe_prev on_swipe_prev invoke_swipe_prev() -> ();
        call swipe_next on_swipe_next invoke_swipe_next() -> ();
        call show_artist on_show_artist invoke_show_artist() -> ();
        call show_album on_show_album invoke_show_album() -> ();
    }
}

globals! {
    QueueState {
        prop rows get_rows set_rows: ModelRc<ListRow> = Default::default();
        /// Index of the current song in `rows`.
        prop current_index get_current_index set_current_index: i32 = 0;
        /// Scroll request (`QueueViewModel.scrollTo`): bump `scroll-serial` to bring row
        /// `scroll-index` into view (to the top) if it is not fully visible.
        prop scroll_index get_scroll_index set_scroll_index: i32 = -1;
        prop scroll_serial get_scroll_serial set_scroll_serial: i32 = 0;
        // `a0`: index
        call item_clicked on_item_clicked invoke_item_clicked(a0: i32) -> ();
        call move_row on_move_row invoke_move_row(a0: i32, a1: i32) -> ();
        call remove_row on_remove_row invoke_remove_row(a0: i32) -> ();
    }
}

// ---------------------------------------------------------------------------------------------
// Menus and dialogs

/// One option of an item menu (list/menu/Menu.kt).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MenuItem {
    /// Action id without "action_" (play, shuffle, detail, play_next, queue_add, playlist_add,
    /// artist_details, album_details, share, rename, import, export, delete, …).
    pub action: SharedString,
    pub label_key: SharedString,
    pub icon: &'static Icon,
    pub enabled: bool,
}

globals! {
    MenuState {
        /// Type label key (lbl_song, lbl_album, lbl_ep, lbl_artist, …).
        prop type_key get_type_key set_type_key: SharedString = Default::default();
        /// The item: title, info line (InfoKind + counts), cover, type.
        prop item get_item set_item: ListRow = Default::default();
        prop items get_items set_items: ModelRc<MenuItem> = Default::default();
        call action on_action invoke_action(a0: SharedString) -> ();
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SortOption {
    pub key: SharedString,
    pub id: i32,
}

globals! {
    SortState {
        prop modes get_modes set_modes: ModelRc<SortOption> = Default::default();
        prop selected_mode get_selected_mode set_selected_mode: i32 = Default::default();
        /// 0 = ascending, 1 = descending, -1 = none (direction not applicable).
        prop direction get_direction set_direction: i32 = Default::default();
        // `a0`: mode id
        // `a1`: direction
        call apply on_apply invoke_apply(a0: i32, a1: i32) -> ();
    }
}

globals! {
    PlaylistDialogState {
        /// true: rename, false: new playlist.
        prop renaming get_renaming set_renaming: bool = Default::default();
        prop name get_name set_name: SharedString = Default::default();
        prop placeholder get_placeholder set_placeholder: SharedString = Default::default();
        prop name_valid get_name_valid set_name_valid: bool = true;
        prop playlist_name get_playlist_name set_playlist_name: SharedString = Default::default();
        /// Export: 0 = relative, 1 = absolute paths; windows-compatible paths.
        prop path_style get_path_style set_path_style: i32 = 0;
        prop windows_paths get_windows_paths set_windows_paths: bool = false;
        /// Add-to-playlist / music-choices pickers.
        prop picker_title_key get_picker_title_key set_picker_title_key: SharedString = Default::default();
        prop choices get_choices set_choices: ModelRc<ListRow> = Default::default();
        call name_edited on_name_edited invoke_name_edited(a0: SharedString) -> ();
        call confirm_name on_confirm_name invoke_confirm_name(a0: SharedString) -> ();
        call confirm_delete on_confirm_delete invoke_confirm_delete() -> ();
        call confirm_export on_confirm_export invoke_confirm_export(a0: i32, a1: bool) -> ();
        // `a0`: row id
        call choose on_choose invoke_choose(a0: i32) -> ();
        call new_playlist on_new_playlist invoke_new_playlist() -> ();
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct PropertyRow {
    pub name_key: SharedString,
    pub value: SharedString,
}

globals! {
    SongDetailState {
        prop properties get_properties set_properties: ModelRc<PropertyRow> = Default::default();
    }
}

globals! {
    MessageState {
        prop title_key get_title_key set_title_key: SharedString = Default::default();
        prop message_key get_message_key set_message_key: SharedString = Default::default();
        prop message get_message set_message: SharedString = Default::default();
        prop confirm_key get_confirm_key set_confirm_key: SharedString = "lbl_ok".into();
        prop cancel_key get_cancel_key set_cancel_key: SharedString = Default::default();
        call confirm on_confirm invoke_confirm() -> ();
    }
}

globals! {
    ErrorState {
        prop trace get_trace set_trace: SharedString = Default::default();
        call copy on_copy invoke_copy() -> ();
        call report on_report invoke_report() -> ();
        call retry on_retry invoke_retry() -> ();
    }
}

// ---------------------------------------------------------------------------------------------
// Settings

#[derive(Clone, Debug, Default, PartialEq)]
pub struct AccentChoice {
    /// Accent index (persisted).
    pub index: i32,
    pub name_key: SharedString,
    pub primary: Color,
    pub dynamic: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct LocationRow {
    pub path: SharedString,
}

globals! {
    SettingsState {
        // UI
        // 0 auto, 1 light, 2 dark, 3 OLED (set_key_theme, set_key_black_theme)
        prop theme get_theme set_theme: i32 = 0;
        prop accent get_accent set_accent: i32 = 5;
        prop accents get_accents set_accents: ModelRc<AccentChoice> = Default::default();
        prop round_mode get_round_mode set_round_mode: bool = true;
        // Personalize
        prop tabs get_tabs set_tabs: ModelRc<TabSetting> = Default::default();
        prop bar_action get_bar_action set_bar_action: i32 = 0;
        prop lockscreen_player get_lockscreen_player set_lockscreen_player: bool = false;
        prop play_in_list_with get_play_in_list_with set_play_in_list_with: i32 = 0;
        prop play_in_parent_with get_play_in_parent_with set_play_in_parent_with: i32 = 0;
        prop keep_shuffle get_keep_shuffle set_keep_shuffle: bool = true;
        prop task_exit get_task_exit set_task_exit: bool = false;
        // Content
        prop observing get_observing set_observing: bool = false;
        prop auto_sort_names get_auto_sort_names set_auto_sort_names: bool = true;
        prop hide_collaborators get_hide_collaborators set_hide_collaborators: bool = false;
        prop cover_mode get_cover_mode set_cover_mode: i32 = 2;
        prop square_covers get_square_covers set_square_covers: bool = false;
        /// Separators: ",", ";", "/", "+", "&"
        prop separators get_separators set_separators: ModelRc<bool> = [false, false, false, false, false].into();
        // Audio
        prop headset_autoplay get_headset_autoplay set_headset_autoplay: bool = false;
        prop rewind_prev get_rewind_prev set_rewind_prev: bool = true;
        prop repeat_pause get_repeat_pause set_repeat_pause: bool = false;
        prop remember_pause get_remember_pause set_remember_pause: bool = false;
        prop replay_gain get_replay_gain set_replay_gain: i32 = 2;
        prop pre_amp_with get_pre_amp_with set_pre_amp_with: f32 = 0.0;
        prop pre_amp_without get_pre_amp_without set_pre_amp_without: f32 = 0.0;
        // Music locations dialog
        // 0 file picker (SAF), 1 system database
        prop locations_mode get_locations_mode set_locations_mode: i32 = 0;
        // 0 include, 1 exclude
        prop filter_mode get_filter_mode set_filter_mode: i32 = 0;
        prop music_locations get_music_locations set_music_locations: ModelRc<LocationRow> = Default::default();
        prop filtered_locations get_filtered_locations set_filtered_locations: ModelRc<LocationRow> = Default::default();
        prop with_hidden get_with_hidden set_with_hidden: bool = false;
        prop exclude_non_music get_exclude_non_music set_exclude_non_music: bool = true;
        prop saf_multithread get_saf_multithread set_saf_multithread: bool = false;
        prop storage_granted get_storage_granted set_storage_granted: bool = true;
        /// The list preference shown in the int-list dialog: its title key, entry keys and value.
        prop list_title_key get_list_title_key set_list_title_key: SharedString = Default::default();
        prop list_entry_keys get_list_entry_keys set_list_entry_keys: ModelRc<SharedString> = Default::default();
        prop list_entry_icons get_list_entry_icons set_list_entry_icons: ModelRc<&'static Icon> = Default::default();
        prop list_selected get_list_selected set_list_selected: i32 = Default::default();
        /// A preference changed. `key` is the Android preference key (set_key_* value, e.g.
        /// "KEY_THEME2"), values are passed as int/bool/float.
        call int_changed on_int_changed invoke_int_changed(a0: SharedString, a1: i32) -> ();
        call bool_changed on_bool_changed invoke_bool_changed(a0: SharedString, a1: bool) -> ();
        call float_changed on_float_changed invoke_float_changed(a0: SharedString, a1: f32) -> ();
        /// A preference row that opens a dialog or performs an action was clicked (by key).
        call preference_clicked on_preference_clicked invoke_preference_clicked(a0: SharedString) -> ();
        call tabs_changed on_tabs_changed invoke_tabs_changed(a0: ModelRc<TabSetting>) -> ();
        call separators_changed on_separators_changed invoke_separators_changed(a0: ModelRc<bool>) -> ();
        // `a0`: filtered list
        call add_location on_add_location invoke_add_location(a0: bool) -> ();
        call remove_location on_remove_location invoke_remove_location(a0: bool, a1: i32) -> ();
        call grant_storage on_grant_storage invoke_grant_storage() -> ();
        call list_chosen on_list_chosen invoke_list_chosen(a0: i32) -> ();
        /// Locations dialog: "Save" (after the int/bool-changed calls carrying the dialog values).
        call locations_saved on_locations_saved invoke_locations_saved() -> ();
        /// Locations dialog: the load mode toggle changed (0 file picker, 1 system database), so
        /// `filtered-locations` shows the excluded (file picker) or filtered (system) folders.
        call locations_mode_changed on_locations_mode_changed invoke_locations_mode_changed(a0: i32) -> ();
    }
}

globals! {
    AboutState {
        prop version get_version set_version: SharedString = env!("CARGO_PKG_VERSION").into();
        prop songs get_songs set_songs: i32 = Default::default();
        prop albums get_albums set_albums: i32 = Default::default();
        prop artists get_artists set_artists: i32 = Default::default();
        prop genres get_genres set_genres: i32 = Default::default();
        prop total_duration get_total_duration set_total_duration: SharedString = Default::default();
        prop total_size get_total_size set_total_size: SharedString = Default::default();
        /// Opens a link: "code", "wiki", "licenses", "profile", "donate", "github".
        call open_link on_open_link invoke_open_link(a0: SharedString) -> ();
    }
}

// ---------------------------------------------------------------------------------------------
// Lockscreen player (playback/lockscreen/LockscreenActivity.kt)

globals! {
    LockscreenState {
        /// Formatted locally by the platform (TextClock).
        prop time get_time set_time: SharedString = Default::default();
        prop date get_date set_date: SharedString = Default::default();
        /// Blurred backdrop (a downscaled copy of the art); `cover` is the full uncropped art.
        prop backdrop get_backdrop set_backdrop: Image = Default::default();
        call unlock on_unlock invoke_unlock() -> ();
    }
}

