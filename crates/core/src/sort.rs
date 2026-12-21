//! List sorting (`Sort.kt`), reproducing the original's successive stable sorts exactly
//! (Kotlin `sortBy` puts `null` first, `sortByDescending` puts it last).

use std::cmp::Ordering;

use musikr::{AlbumId, ArtistId, GenreId, Library, Playlist, SongId};

use crate::settings::keys::codes;
use crate::text::Text;

/// A sort mode (`Sort.Mode`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SortMode {
    /// By name.
    ByName,
    /// By (album) artist.
    ByArtist,
    /// By album.
    ByAlbum,
    /// By (album) date.
    ByDate,
    /// By duration.
    ByDuration,
    /// By song count.
    ByCount,
    /// By disc.
    ByDisc,
    /// By track.
    ByTrack,
    /// By date added.
    ByDateAdded,
}

/// Sort direction.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Direction {
    /// Ascending.
    Ascending,
    /// Descending.
    Descending,
}

/// A sort configuration (`Sort`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Sort {
    /// The mode.
    pub mode: SortMode,
    /// The direction.
    pub direction: Direction,
}

impl SortMode {
    /// All modes.
    pub const ALL: [SortMode; 9] = [
        SortMode::ByName,
        SortMode::ByArtist,
        SortMode::ByAlbum,
        SortMode::ByDate,
        SortMode::ByDuration,
        SortMode::ByCount,
        SortMode::ByDisc,
        SortMode::ByTrack,
        SortMode::ByDateAdded,
    ];

    /// The integer code.
    pub fn int_code(self) -> i32 {
        match self {
            SortMode::ByName => codes::SORT_BY_NAME,
            SortMode::ByArtist => codes::SORT_BY_ARTIST,
            SortMode::ByAlbum => codes::SORT_BY_ALBUM,
            SortMode::ByDate => codes::SORT_BY_YEAR,
            SortMode::ByDuration => codes::SORT_BY_DURATION,
            SortMode::ByCount => codes::SORT_BY_COUNT,
            SortMode::ByDisc => codes::SORT_BY_DISC,
            SortMode::ByTrack => codes::SORT_BY_TRACK,
            SortMode::ByDateAdded => codes::SORT_BY_DATE_ADDED,
        }
    }

    /// Parse an integer code.
    pub fn from_int_code(code: i32) -> Option<SortMode> {
        Self::ALL.into_iter().find(|m| m.int_code() == code)
    }

    /// The label key.
    pub fn label_key(self) -> &'static str {
        match self {
            SortMode::ByName => "lbl_name",
            SortMode::ByArtist => "lbl_artist",
            SortMode::ByAlbum => "lbl_album",
            SortMode::ByDate => "lbl_date",
            SortMode::ByDuration => "lbl_duration",
            SortMode::ByCount => "lbl_song_count",
            SortMode::ByDisc => "lbl_disc",
            SortMode::ByTrack => "lbl_track",
            SortMode::ByDateAdded => "lbl_date_added",
        }
    }

    /// The label.
    pub fn label(self) -> Text {
        Text::res(self.label_key())
    }
}

impl Sort {
    /// Construct.
    pub const fn new(mode: SortMode, direction: Direction) -> Sort {
        Sort { mode, direction }
    }

    /// `mode.intCode << 1 | (ascending ? 1 : 0)`.
    pub fn int_code(self) -> i32 {
        (self.mode.int_code() << 1) | if self.direction == Direction::Ascending { 1 } else { 0 }
    }

    /// Parse an integer code.
    pub fn from_int_code(code: i32) -> Option<Sort> {
        let direction = if code & 1 == 1 { Direction::Ascending } else { Direction::Descending };
        Some(Sort { mode: SortMode::from_int_code(code >> 1)?, direction })
    }

    /// Sort songs in place. Unsupported modes leave the list unchanged.
    pub fn songs(self, lib: &Library, songs: &mut [SongId]) {
        let s = |id: &SongId| lib.song(*id);
        let asc = self.direction == Direction::Ascending;
        let by_name = |v: &mut [SongId]| v.sort_by(|a, b| s(a).name.compare(&s(b).name));
        let by_track = |v: &mut [SongId]| v.sort_by_key(|a| s(a).track);
        let by_disc = |v: &mut [SongId]| v.sort_by(|a, b| s(a).disc.cmp(&s(b).disc));
        let album_name = |id: &SongId| &lib.album(s(id).album).name;
        let album_dates = |id: &SongId| lib.album(s(id).album).dates.as_ref();
        match self.mode {
            SortMode::ByName => dir_sort(songs, asc, |a, b| s(a).name.compare(&s(b).name)),
            SortMode::ByAlbum => {
                by_name(songs);
                by_track(songs);
                by_disc(songs);
                dir_sort(songs, asc, |a, b| album_name(a).compare(album_name(b)));
            }
            SortMode::ByArtist => {
                by_name(songs);
                by_track(songs);
                by_disc(songs);
                songs.sort_by(|a, b| album_name(a).compare(album_name(b)));
                songs.sort_by(|a, b| opt_cmp(album_dates(b), album_dates(a), |x, y| x.compare(y)));
                let first_artist = |id: &SongId| s(id).artists.first().map(|a| &lib.artist(*a).name);
                dir_sort_opt(songs, asc, first_artist, |x, y| x.compare(y));
            }
            SortMode::ByDate => {
                by_name(songs);
                by_track(songs);
                by_disc(songs);
                songs.sort_by(|a, b| album_name(b).compare(album_name(a)));
                dir_sort_opt(songs, asc, album_dates, |x, y| x.compare(y));
            }
            SortMode::ByDuration => {
                by_name(songs);
                dir_sort(songs, asc, |a, b| s(a).duration_ms.cmp(&s(b).duration_ms));
            }
            SortMode::ByDisc => {
                by_name(songs);
                by_track(songs);
                dir_sort_opt(songs, asc, |id| s(id).disc.as_ref(), |x, y| x.cmp(y));
            }
            SortMode::ByTrack => {
                by_name(songs);
                dir_sort_opt(songs, asc, |id| s(id).track, |x, y| x.cmp(&y));
                by_disc(songs);
            }
            SortMode::ByDateAdded => {
                by_name(songs);
                dir_sort(songs, asc, |a, b| s(a).added_ms.cmp(&s(b).added_ms));
            }
            SortMode::ByCount => {}
        }
    }

    /// Sort albums in place.
    pub fn albums(self, lib: &Library, albums: &mut [AlbumId]) {
        let al = |id: &AlbumId| lib.album(*id);
        let asc = self.direction == Direction::Ascending;
        let by_name = |v: &mut [AlbumId]| v.sort_by(|a, b| al(a).name.compare(&al(b).name));
        match self.mode {
            SortMode::ByName => dir_sort(albums, asc, |a, b| al(a).name.compare(&al(b).name)),
            SortMode::ByArtist => {
                by_name(albums);
                albums.sort_by(|a, b| opt_cmp(al(b).dates.as_ref(), al(a).dates.as_ref(), |x, y| x.compare(y)));
                let first_artist = |id: &AlbumId| al(id).artists.first().map(|a| &lib.artist(*a).name);
                dir_sort_opt(albums, asc, first_artist, |x, y| x.compare(y));
            }
            SortMode::ByDate => {
                by_name(albums);
                dir_sort_opt(albums, asc, |id| al(id).dates.as_ref(), |x, y| x.compare(y));
            }
            SortMode::ByDuration => {
                by_name(albums);
                dir_sort(albums, asc, |a, b| al(a).duration_ms.cmp(&al(b).duration_ms));
            }
            SortMode::ByCount => {
                by_name(albums);
                dir_sort(albums, asc, |a, b| al(a).songs.len().cmp(&al(b).songs.len()));
            }
            SortMode::ByDateAdded => {
                by_name(albums);
                dir_sort(albums, asc, |a, b| al(a).added_ms.cmp(&al(b).added_ms));
            }
            _ => {}
        }
    }

    /// Sort artists in place.
    pub fn artists(self, lib: &Library, artists: &mut [ArtistId]) {
        let ar = |id: &ArtistId| lib.artist(*id);
        let asc = self.direction == Direction::Ascending;
        // The original's artist duration is null for artists without songs.
        let duration = |id: &ArtistId| (!ar(id).songs.is_empty()).then(|| ar(id).duration_ms);
        match self.mode {
            SortMode::ByName => dir_sort(artists, asc, |a, b| ar(a).name.compare(&ar(b).name)),
            SortMode::ByDuration => {
                artists.sort_by(|a, b| ar(a).name.compare(&ar(b).name));
                dir_sort_opt(artists, asc, duration, |x, y| x.cmp(&y));
            }
            SortMode::ByCount => {
                artists.sort_by(|a, b| ar(a).name.compare(&ar(b).name));
                dir_sort(artists, asc, |a, b| ar(a).songs.len().cmp(&ar(b).songs.len()));
            }
            _ => {}
        }
    }

    /// Sort genres in place.
    pub fn genres(self, lib: &Library, genres: &mut [GenreId]) {
        let g = |id: &GenreId| lib.genre(*id);
        let asc = self.direction == Direction::Ascending;
        match self.mode {
            SortMode::ByName => dir_sort(genres, asc, |a, b| g(a).name.compare(&g(b).name)),
            SortMode::ByDuration => {
                genres.sort_by(|a, b| g(a).name.compare(&g(b).name));
                dir_sort(genres, asc, |a, b| g(a).duration_ms.cmp(&g(b).duration_ms));
            }
            SortMode::ByCount => {
                genres.sort_by(|a, b| g(a).name.compare(&g(b).name));
                dir_sort(genres, asc, |a, b| g(a).songs.len().cmp(&g(b).songs.len()));
            }
            _ => {}
        }
    }

    /// Sort playlists in place.
    pub fn playlists(self, playlists: &mut [&Playlist]) {
        let asc = self.direction == Direction::Ascending;
        match self.mode {
            SortMode::ByName => dir_sort(playlists, asc, |a, b| a.name.compare(&b.name)),
            SortMode::ByDuration => {
                playlists.sort_by(|a, b| a.name.compare(&b.name));
                dir_sort(playlists, asc, |a, b| a.duration_ms.cmp(&b.duration_ms));
            }
            SortMode::ByCount => {
                playlists.sort_by(|a, b| a.name.compare(&b.name));
                dir_sort(playlists, asc, |a, b| a.songs.len().cmp(&b.songs.len()));
            }
            _ => {}
        }
    }

    /// Convenience: sorted copy of songs.
    pub fn sorted_songs(self, lib: &Library, songs: &[SongId]) -> Vec<SongId> {
        let mut v = songs.to_vec();
        self.songs(lib, &mut v);
        v
    }

    /// Convenience: sorted copy of albums.
    pub fn sorted_albums(self, lib: &Library, albums: &[AlbumId]) -> Vec<AlbumId> {
        let mut v = albums.to_vec();
        self.albums(lib, &mut v);
        v
    }

    /// Convenience: sorted copy of artists.
    pub fn sorted_artists(self, lib: &Library, artists: &[ArtistId]) -> Vec<ArtistId> {
        let mut v = artists.to_vec();
        self.artists(lib, &mut v);
        v
    }

    /// Convenience: sorted copy of genres.
    pub fn sorted_genres(self, lib: &Library, genres: &[GenreId]) -> Vec<GenreId> {
        let mut v = genres.to_vec();
        self.genres(lib, &mut v);
        v
    }

    /// Convenience: the library's playlists sorted, as UIDs.
    pub fn sorted_playlists(self, lib: &Library) -> Vec<musikr::Uid> {
        let mut v: Vec<&Playlist> = lib.playlists().iter().collect();
        self.playlists(&mut v);
        v.into_iter().map(|p| p.uid).collect()
    }
}

/// `sortBy` / `sortByDescending` on a non-null key.
fn dir_sort<T>(v: &mut [T], asc: bool, cmp: impl Fn(&T, &T) -> Ordering) {
    if asc { v.sort_by(|a, b| cmp(a, b)) } else { v.sort_by(|a, b| cmp(b, a)) }
}

/// `sortBy` / `sortByDescending` on a nullable key: nulls first ascending, last descending.
fn dir_sort_opt<T, K>(v: &mut [T], asc: bool, key: impl Fn(&T) -> Option<K>, cmp: impl Fn(K, K) -> Ordering) {
    if asc {
        v.sort_by(|a, b| opt_cmp(key(a), key(b), &cmp));
    } else {
        v.sort_by(|a, b| opt_cmp(key(b), key(a), &cmp));
    }
}

/// Kotlin `compareValues` with nulls first.
fn opt_cmp<K>(a: Option<K>, b: Option<K>, cmp: impl Fn(K, K) -> Ordering) -> Ordering {
    match (a, b) {
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Less,
        (Some(_), None) => Ordering::Greater,
        (Some(a), Some(b)) => cmp(a, b),
    }
}

/// The sort mode choices of every sortable list (`*SortDialog.getModeChoices`).
pub mod choices {
    use super::SortMode::{self, *};

    /// Home songs.
    pub const SONGS: &[SortMode] = &[ByName, ByArtist, ByAlbum, ByDate, ByDuration, ByDateAdded];
    /// Home albums.
    pub const ALBUMS: &[SortMode] = &[ByName, ByArtist, ByDate, ByDuration, ByCount, ByDateAdded];
    /// Home artists.
    pub const ARTISTS: &[SortMode] = &[ByName, ByDuration, ByCount];
    /// Home genres.
    pub const GENRES: &[SortMode] = &[ByName, ByDuration, ByCount];
    /// Home playlists.
    pub const PLAYLISTS: &[SortMode] = &[ByName, ByDuration, ByCount];
    /// Album detail songs.
    pub const ALBUM_SONGS: &[SortMode] = &[ByDisc, ByTrack];
    /// Artist detail songs.
    pub const ARTIST_SONGS: &[SortMode] = &[ByName, ByAlbum, ByDate, ByDuration];
    /// Genre detail songs.
    pub const GENRE_SONGS: &[SortMode] = &[ByName, ByArtist, ByAlbum, ByDate, ByDuration];
    /// Playlist songs (edit mode only).
    pub const PLAYLIST_SONGS: &[SortMode] = &[ByName, ByArtist, ByAlbum, ByDate, ByDuration];
}

/// State of a sort dialog (`SortDialog`): choices, the pending selection and whether it can be
/// saved (it differs from the initial sort).
#[derive(Clone, Debug, PartialEq)]
pub struct SortDialogState {
    /// Selectable modes.
    pub choices: Vec<SortMode>,
    /// The sort when the dialog opened.
    pub initial: Option<Sort>,
    /// The selected mode.
    pub mode: Option<SortMode>,
    /// The selected direction.
    pub direction: Direction,
}

impl SortDialogState {
    /// Open the dialog.
    pub fn new(choices: &[SortMode], initial: Option<Sort>) -> Self {
        SortDialogState {
            choices: choices.to_vec(),
            initial,
            mode: initial.map(|s| s.mode),
            direction: initial.map(|s| s.direction).unwrap_or(Direction::Ascending),
        }
    }

    /// Select a mode.
    pub fn select_mode(&mut self, mode: SortMode) {
        if self.choices.contains(&mode) {
            self.mode = Some(mode);
        }
    }

    /// Select a direction.
    pub fn select_direction(&mut self, direction: Direction) {
        self.direction = direction;
    }

    /// The pending sort.
    pub fn current(&self) -> Option<Sort> {
        self.mode.map(|mode| Sort { mode, direction: self.direction })
    }

    /// Whether "save" is enabled.
    pub fn can_save(&self) -> bool {
        self.current().is_some_and(|c| Some(c) != self.initial)
    }
}
