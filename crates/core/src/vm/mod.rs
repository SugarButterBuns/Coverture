//! UI-toolkit agnostic view models for every screen and dialog.
//!
//! Conventions:
//! - Every view model is cheap to clone, holds its state behind a mutex and exposes a
//!   [`Notifier`](crate::util::Notifier) (`revision()` + `subscribe()`); UIs re-read state after a
//!   notification. Notifications arrive on arbitrary threads.
//! - User-visible strings are [`Text`] values (original string resource keys + args).
//! - Music is addressed by [`Uid`] in actions and navigation (like the original's navigation
//!   arguments), so stale rows never act on the wrong item after a library reload.
//! - One-shot events (navigation, decisions, toasts) are [`Event`](crate::util::Event) slots the
//!   UI consumes, mirroring the original `MutableEvent`s.

pub mod about;
pub mod auto;
pub mod detail;
pub mod dialogs;
pub mod home;
pub mod list;
pub mod lockscreen;
pub mod menu;
pub mod music;
pub mod picker;
pub mod playback;
pub mod queue;
pub mod search;
pub mod widget;

use musikr::{AlbumId, ArtistId, GenreId, Library, Playlist, SongId, Uid};
use ::playback::PlaySong;
use ::playback::settings::WhichKind;

use crate::format;
use crate::image::CoverRequest;
use crate::model::Music;
use crate::player::ParentRef;
use crate::runtime::AppRuntime;
use crate::settings::AppSettings;
use crate::sort::{Sort, SortMode};
use crate::text::Text;

pub use about::AboutViewModel;
pub use detail::{DetailPickerViewModel, DetailViewModel};
pub use home::HomeViewModel;
pub use list::ListViewModel;
pub use menu::MenuViewModel;
pub use music::MusicViewModel;
pub use picker::PlaylistPickerViewModel;
pub use playback::{PlaybackPickerViewModel, PlaybackViewModel};
pub use queue::QueueViewModel;
pub use search::SearchViewModel;

/// How to play a song, with parents as [`ParentRef`]s.
pub type PlayWith = PlaySong<ParentRef>;

/// `PlaybackSettings.playInListWith`.
pub fn play_in_list_with(settings: &AppSettings) -> PlayWith {
    PlaySong::from_int_code(settings.playback().play_in_list_with, None).unwrap_or(PlaySong::FromAll)
}

/// `PlaybackSettings.inParentPlaybackMode`.
pub fn in_parent_playback_mode(settings: &AppSettings) -> Option<PlayWith> {
    settings.playback().in_parent_playback_mode.and_then(|c| PlaySong::<ParentRef>::from_int_code(c, None))
}

/// Re-type a `PlaySong` code with a parent (helper for UIs persisting choices).
pub fn play_with_from_code(code: i32, parent: Option<ParentRef>) -> Option<PlayWith> {
    let which = parent.map(|p| {
        let kind = match p {
            ParentRef::Artist(_) => WhichKind::Artist,
            ParentRef::Genre(_) => WhichKind::Genre,
            ParentRef::Playlist(_) => WhichKind::Playlist,
            ParentRef::Album(_) => WhichKind::Other,
        };
        (p, kind)
    });
    PlaySong::from_int_code(code, which)
}

/// Header styles (`BasicHeader`, `SortHeader`, `EditHeader`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HeaderKind {
    /// A plain section header.
    Basic,
    /// A header with a sort button.
    Sort,
    /// A header with an edit button (playlists).
    Edit,
}

/// A list row for a music item.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    /// The item (ids valid in the library snapshot the row was built from).
    pub music: Music,
    /// The item's UID.
    pub uid: Uid,
    /// Primary text.
    pub title: Text,
    /// Secondary text.
    pub subtitle: Text,
    /// Track number shown instead of the cover (album detail song rows), or `None`.
    pub number: Option<Text>,
    /// Duration text (album detail rows), or `None`.
    pub duration: Option<Text>,
    /// The cover to draw.
    pub cover: Option<CoverRequest>,
    /// Whether the cover is drawn as a circle (artists).
    pub circular: bool,
}

/// An item in a list (the original's `Item` hierarchy).
#[derive(Clone, Debug, PartialEq)]
pub enum Item {
    /// A section header.
    Header {
        /// The section name.
        title: Text,
        /// Its style.
        kind: HeaderKind,
    },
    /// A divider before a header (`PlainDivider` / `DiscDivider`).
    Divider,
    /// A disc group header.
    Disc {
        /// "Disc N" or "No disc".
        title: Text,
        /// The disc subtitle, if any.
        subtitle: Option<Text>,
    },
    /// A music row.
    Music(Row),
}

impl Item {
    /// The music row, if this is one.
    pub fn row(&self) -> Option<&Row> {
        match self {
            Item::Music(r) => Some(r),
            _ => None,
        }
    }
}

/// The "now playing" highlight for a list.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PlayingIndicator {
    /// The highlighted item.
    pub music: Option<Music>,
    /// Whether it is playing (animated) or paused.
    pub is_playing: bool,
}

/// Navigation requests (`Show`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Show {
    /// The song properties dialog.
    SongDetails(Uid),
    /// An album.
    AlbumDetails(Uid),
    /// A song's album (scrolls to the song in the original).
    SongAlbumDetails {
        /// The song.
        song: Uid,
        /// Its album.
        album: Uid,
    },
    /// An artist.
    ArtistDetails(Uid),
    /// Choose which of a song's artists to show.
    SongArtistDecision(Uid),
    /// Choose which of an album's artists to show.
    AlbumArtistDecision(Uid),
    /// A genre.
    GenreDetails(Uid),
    /// A playlist.
    PlaylistDetails(Uid),
}

/// Build a row for a home list / search result (`SongViewHolder` etc.).
pub fn row(lib: &Library, music: Music) -> Row {
    match music {
        Music::Song(s) => song_row(lib, s),
        Music::Album(a) => album_row(lib, a),
        Music::Artist(a) => artist_row(lib, a),
        Music::Genre(g) => genre_row(lib, g),
        Music::Playlist(p) => playlist_row(lib, lib.find_playlist(&p).expect("playlist in library")),
    }
}

fn base(lib: &Library, music: Music, title: Text, subtitle: Text) -> Row {
    Row {
        uid: music.uid(lib),
        cover: CoverRequest::music(lib, &music),
        circular: matches!(music, Music::Artist(_)),
        music,
        title,
        subtitle,
        number: None,
        duration: None,
    }
}

/// A song row: name, artists.
pub fn song_row(lib: &Library, s: SongId) -> Row {
    let song = lib.song(s);
    base(lib, Music::Song(s), format::name(&song.name), format::artist_names(lib, &song.artists))
}

/// An album row: name, artists.
pub fn album_row(lib: &Library, a: AlbumId) -> Row {
    let album = lib.album(a);
    base(lib, Music::Album(a), format::name(&album.name), format::artist_names(lib, &album.artists))
}

/// The artist counts line (`fmt_two(albums, songs)`).
pub fn artist_info(lib: &Library, a: ArtistId) -> Text {
    let artist = lib.artist(a);
    Text::fmt(
        "fmt_two",
        vec![
            if artist.explicit_albums.is_empty() {
                Text::res("def_album_count")
            } else {
                Text::plural("fmt_album_count", artist.explicit_albums.len())
            }
            .into(),
            if artist.songs.is_empty() {
                Text::res("def_song_count")
            } else {
                Text::plural("fmt_song_count", artist.songs.len())
            }
            .into(),
        ],
    )
}

/// An artist row: name, album/song counts.
pub fn artist_row(lib: &Library, a: ArtistId) -> Row {
    base(lib, Music::Artist(a), format::name(&lib.artist(a).name), artist_info(lib, a))
}

/// The genre counts line.
pub fn genre_info(lib: &Library, g: GenreId) -> Text {
    let genre = lib.genre(g);
    Text::fmt(
        "fmt_two",
        vec![
            Text::plural("fmt_artist_count", genre.artists.len()).into(),
            Text::plural("fmt_song_count", genre.songs.len()).into(),
        ],
    )
}

/// A genre row: name, artist/song counts.
pub fn genre_row(lib: &Library, g: GenreId) -> Row {
    base(lib, Music::Genre(g), format::name(&lib.genre(g).name), genre_info(lib, g))
}

/// The playlist song count line.
pub fn playlist_info(p: &Playlist) -> Text {
    if p.songs.is_empty() { Text::res("def_song_count") } else { Text::plural("fmt_song_count", p.songs.len()) }
}

/// A playlist row: name, song count.
pub fn playlist_row(lib: &Library, p: &Playlist) -> Row {
    base(lib, Music::Playlist(p.uid), format::name(&p.name), playlist_info(p))
}

/// Fast-scroll popup text for an item in a list sorted by `sort` (the `getPopupData` of each
/// home list). `None` means no popup.
pub fn popup(lib: &Library, music: &Music, sort: Sort) -> Option<String> {
    use SortMode::*;
    let year = |ms: i64| Some(format::year_of_ms(ms).to_string());
    match music {
        Music::Song(s) => {
            let song = lib.song(*s);
            match sort.mode {
                ByName => Some(format::name_thumb(&song.name)),
                ByArtist => {
                    let album = lib.album(song.album);
                    Some(album.artists.first().map(|a| format::name_thumb(&lib.artist(*a).name)).unwrap_or_else(|| "?".into()))
                }
                ByAlbum => Some(format::name_thumb(&lib.album(song.album).name)),
                ByDate => song.date.as_ref().map(|d| d.year().to_string()),
                ByDuration => Some(format::duration_popup(song.duration_ms)),
                ByDateAdded => year(song.added_ms),
                _ => None,
            }
        }
        Music::Album(a) => {
            let album = lib.album(*a);
            match sort.mode {
                ByName => Some(format::name_thumb(&album.name)),
                ByArtist => Some(
                    album.artists.first().map(|a| format::name_thumb(&lib.artist(*a).name)).unwrap_or_else(|| "?".into()),
                ),
                ByDate => album.dates.as_ref().map(|d| d.min.year().to_string()),
                ByDuration => Some(format::duration_popup(album.duration_ms)),
                ByCount => Some(album.songs.len().to_string()),
                ByDateAdded => year(album.added_ms),
                _ => None,
            }
        }
        Music::Artist(a) => {
            let artist = lib.artist(*a);
            match sort.mode {
                ByName => Some(format::name_thumb(&artist.name)),
                ByDuration => (!artist.songs.is_empty()).then(|| format::duration_popup(artist.duration_ms)),
                ByCount => (!artist.songs.is_empty()).then(|| artist.songs.len().to_string()),
                _ => None,
            }
        }
        Music::Genre(g) => {
            let genre = lib.genre(*g);
            match sort.mode {
                ByName => Some(format::name_thumb(&genre.name)),
                ByDuration => Some(format::duration_popup(genre.duration_ms)),
                ByCount => Some(genre.songs.len().to_string()),
                _ => None,
            }
        }
        Music::Playlist(p) => {
            let p = lib.find_playlist(p)?;
            match sort.mode {
                ByName => Some(format::name_thumb(&p.name)),
                ByDuration => Some(format::duration_popup(p.duration_ms)),
                ByCount => Some(p.songs.len().to_string()),
                _ => None,
            }
        }
    }
}

/// Resolve UIDs of songs against a library, dropping missing ones.
pub fn find_songs(lib: &Library, uids: &[Uid]) -> Vec<SongId> {
    uids.iter().filter_map(|u| lib.find_song(u)).collect()
}

/// Resolve any item by UID.
pub fn find_music(lib: &Library, uid: &Uid) -> Option<Music> {
    lib.find(uid).map(Music::from)
}

/// The songs of an item in the order the original used for "play next" / "add to queue" /
/// "add to playlist" / selection (`albumSongSort`, `artistSongSort`, `genreSongSort`, playlist
/// order).
pub fn ordered_songs(lib: &Library, settings: &AppSettings, music: &Music) -> Vec<SongId> {
    use crate::settings::ListSortKey;
    match music {
        Music::Song(s) => vec![*s],
        Music::Album(a) => settings.sort(ListSortKey::AlbumSongs).sorted_songs(lib, &lib.album(*a).songs),
        Music::Artist(a) => settings.sort(ListSortKey::ArtistSongs).sorted_songs(lib, &lib.artist(*a).songs),
        Music::Genre(g) => settings.sort(ListSortKey::GenreSongs).sorted_songs(lib, &lib.genre(*g).songs),
        Music::Playlist(p) => lib.find_playlist(p).map(|p| p.songs.clone()).unwrap_or_default(),
    }
}

/// UIDs of songs.
pub fn song_uids(lib: &Library, songs: &[SongId]) -> Vec<Uid> {
    songs.iter().map(|s| lib.song(*s).uid).collect()
}

/// All activity-scoped view models, wired together like the original's shared
/// `activityViewModels()`. Menus and dialogs dispatch through this.
#[derive(Clone)]
pub struct ViewModels {
    /// The runtime.
    pub runtime: AppRuntime,
    /// `MusicViewModel`.
    pub music: MusicViewModel,
    /// `HomeViewModel`.
    pub home: HomeViewModel,
    /// `ListViewModel` (selection + menus).
    pub list: ListViewModel,
    /// `DetailViewModel`.
    pub detail: DetailViewModel,
    /// `PlaybackViewModel`.
    pub playback: PlaybackViewModel,
    /// `QueueViewModel`.
    pub queue: QueueViewModel,
    /// `SearchViewModel`.
    pub search: SearchViewModel,
    /// `PlaylistPickerViewModel`.
    pub picker: PlaylistPickerViewModel,
}

impl ViewModels {
    /// Create every view model.
    pub fn new(runtime: &AppRuntime) -> Self {
        ViewModels {
            runtime: runtime.clone(),
            music: MusicViewModel::new(runtime),
            home: HomeViewModel::new(runtime),
            list: ListViewModel::new(runtime),
            detail: DetailViewModel::new(runtime),
            playback: PlaybackViewModel::new(runtime),
            queue: QueueViewModel::new(runtime),
            search: SearchViewModel::new(runtime),
            picker: PlaylistPickerViewModel::new(runtime),
        }
    }

    /// Open a menu dialog model for the pending menu request (`ListViewModel.menu`).
    pub fn open_menu(&self, menu: list::Menu) -> Option<MenuViewModel> {
        MenuViewModel::new(self.clone(), menu)
    }

    /// The selection toolbar's "play next" (`action_selection_play_next`).
    pub fn selection_play_next(&self) {
        let songs = self.list.take_selection();
        self.playback.play_next(&songs);
        self.runtime.platform().show_toast(Text::res("lng_play_next"));
    }

    /// The selection toolbar's "add to playlist" (`action_selection_playlist_add`).
    pub fn selection_add_to_playlist(&self) {
        let songs = self.list.take_selection();
        self.music.add_to_playlist(&songs, None);
    }

    /// Open the selection overflow menu.
    pub fn selection_menu(&self) {
        let songs = self.list.peek_selection();
        self.list.open_menu(list::Menu { res: menu::MenuRes::Selection, target: list::MenuTarget::Selection(songs) });
    }
}

/// How a list should update (`UpdateInstructions`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Instructions {
    /// Diff old and new lists.
    Diff,
    /// Replace everything from `from`.
    Replace {
        /// First replaced position.
        from: usize,
    },
    /// Items were inserted.
    Add {
        /// Position.
        at: usize,
        /// Count.
        size: usize,
    },
    /// An item moved.
    Move {
        /// Source.
        from: usize,
        /// Destination.
        to: usize,
    },
    /// Items were removed.
    Remove {
        /// Position.
        at: usize,
        /// Count.
        size: usize,
    },
}

impl From<::playback::UpdateInstructions> for Instructions {
    fn from(u: ::playback::UpdateInstructions) -> Self {
        use ::playback::UpdateInstructions as U;
        match u {
            U::Replace { from } => Instructions::Replace { from },
            U::Add { at, size } => Instructions::Add { at, size },
            U::Move { from, to } => Instructions::Move { from, to },
            U::Remove { at, size } => Instructions::Remove { at, size },
        }
    }
}
