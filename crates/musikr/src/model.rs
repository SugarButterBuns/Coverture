//! The music library model (`Library.kt`, `Music.kt`, `model/**`).
//!
//! Items live in arenas inside an immutable, `Arc`-shared [`Library`] and refer to each other
//! by typed indices ([`SongId`], [`AlbumId`], [`ArtistId`], [`GenreId`]). Cloning a `Library`
//! is cheap; playlist edits return a new `Library` that shares the device music and only
//! replaces the playlist list. Sorted views are left to the frontend (use [`Name::compare`]).

use std::collections::{HashMap, HashSet};
use std::io;
use std::sync::Arc;

use crate::covers::{Cover, CoverCollection};
use crate::fs::{Format, Path};
use crate::graph::MusicGraph;
use crate::playlist::PlaylistStore;
use crate::tag::{Date, DateRange, Disc, Name, Naming, ReleaseType, ReplayGainAdjustment};
use crate::uid::{Uid, UidItem, Uuid};

macro_rules! id_type {
    ($(#[$m:meta])* $name:ident) => {
        $(#[$m])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub struct $name(pub u32);
        impl $name {
            /// The arena index.
            pub fn index(self) -> usize {
                self.0 as usize
            }
        }
    };
}

id_type!(
    /// Index of a [`Song`] in a [`Library`].
    SongId
);
id_type!(
    /// Index of an [`Album`] in a [`Library`].
    AlbumId
);
id_type!(
    /// Index of an [`Artist`] in a [`Library`].
    ArtistId
);
id_type!(
    /// Index of a [`Genre`] in a [`Library`].
    GenreId
);

/// A song.
#[derive(Clone, Debug)]
pub struct Song {
    /// The canonical UID (v3.6.3 scheme).
    pub uid: Uid,
    /// Compatibility UID (v4.0.0 scheme), accepted by [`Library::find_song`].
    pub v400_uid: Uid,
    /// Compatibility UID (v4.0.1 scheme), accepted by [`Library::find_song`].
    pub v401_uid: Uid,
    /// The MusicBrainz recording ID, if tagged.
    pub music_brainz_id: Option<Uuid>,
    /// The title (or file name without extension).
    pub name: Name,
    /// Track number.
    pub track: Option<i32>,
    /// Disc number and subtitle.
    pub disc: Option<Disc>,
    /// Date.
    pub date: Option<Date>,
    /// The URI used to open the file.
    pub uri: String,
    /// The file path.
    pub path: Path,
    /// The audio format.
    pub format: Format,
    /// File size in bytes.
    pub size: i64,
    /// Duration in milliseconds.
    pub duration_ms: i64,
    /// Bitrate in kbps.
    pub bitrate_kbps: i32,
    /// Sample rate in Hz.
    pub sample_rate_hz: i32,
    /// ReplayGain adjustments.
    pub replay_gain: ReplayGainAdjustment,
    /// Last modification time.
    pub modified_ms: i64,
    /// When the song was added.
    pub added_ms: i64,
    /// The cover, if any.
    pub cover: Option<Cover>,
    /// The album.
    pub album: AlbumId,
    /// The artists (never empty; may be the unknown artist).
    pub artists: Vec<ArtistId>,
    /// The genres (never empty; may be the unknown genre).
    pub genres: Vec<GenreId>,
}

/// An album.
#[derive(Clone, Debug)]
pub struct Album {
    /// The UID.
    pub uid: Uid,
    /// The MusicBrainz release ID, if all variants were tagged consistently.
    pub music_brainz_id: Option<Uuid>,
    /// The name (unknown if neither tagged nor derivable from the folder).
    pub name: Name,
    /// The release type.
    pub release_type: ReleaseType,
    /// Earliest and latest song dates.
    pub dates: Option<DateRange>,
    /// Song covers, most common first.
    pub covers: CoverCollection,
    /// Total duration.
    pub duration_ms: i64,
    /// Earliest song added time.
    pub added_ms: i64,
    /// Album artists (or the song artists if there were no album artist tags).
    pub artists: Vec<ArtistId>,
    /// Songs, in graph insertion order.
    pub songs: Vec<SongId>,
}

/// An artist.
#[derive(Clone, Debug)]
pub struct Artist {
    /// The UID.
    pub uid: Uid,
    /// The MusicBrainz artist ID, if all variants were tagged consistently.
    pub music_brainz_id: Option<Uuid>,
    /// The name.
    pub name: Name,
    /// Songs credited to this artist.
    pub songs: Vec<SongId>,
    /// Albums where this artist is an album artist.
    pub explicit_albums: Vec<AlbumId>,
    /// Other albums containing songs by this artist.
    pub implicit_albums: Vec<AlbumId>,
    /// Genres of this artist's songs.
    pub genres: Vec<GenreId>,
    /// Total duration of the artist's songs.
    pub duration_ms: i64,
    /// Covers of the artist's songs, or of their albums if they have no songs.
    pub covers: CoverCollection,
}

/// A genre.
#[derive(Clone, Debug)]
pub struct Genre {
    /// The UID.
    pub uid: Uid,
    /// The name.
    pub name: Name,
    /// Songs.
    pub songs: Vec<SongId>,
    /// Artists with songs in this genre.
    pub artists: Vec<ArtistId>,
    /// Total duration.
    pub duration_ms: i64,
    /// Song covers.
    pub covers: CoverCollection,
}

/// A user playlist.
#[derive(Clone, Debug)]
pub struct Playlist {
    /// The UID.
    pub uid: Uid,
    /// The name.
    pub name: Name,
    /// Songs in order (duplicates allowed; entries whose song no longer exists are dropped).
    pub songs: Vec<SongId>,
    /// Total duration.
    pub duration_ms: i64,
    /// Song covers.
    pub covers: CoverCollection,
}

/// A reference to any music item.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MusicRef {
    /// A song.
    Song(SongId),
    /// An album.
    Album(AlbumId),
    /// An artist.
    Artist(ArtistId),
    /// A genre.
    Genre(GenreId),
    /// A playlist, by UID.
    Playlist(Uid),
}

struct DeviceMusic {
    songs: Vec<Song>,
    albums: Vec<Album>,
    artists: Vec<Artist>,
    genres: Vec<Genre>,
    song_uids: HashMap<Uid, SongId>,
    v400_uids: HashMap<Uid, SongId>,
    v401_uids: HashMap<Uid, SongId>,
    album_uids: HashMap<Uid, AlbumId>,
    artist_uids: HashMap<Uid, ArtistId>,
    genre_uids: HashMap<Uid, GenreId>,
    paths: HashMap<Path, SongId>,
}

/// The music library: device music plus user playlists.
#[derive(Clone)]
pub struct Library {
    device: Arc<DeviceMusic>,
    playlists: Arc<Vec<Playlist>>,
    store: Arc<dyn PlaylistStore>,
    naming: Naming,
}

impl std::fmt::Debug for Library {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Library")
            .field("songs", &self.device.songs.len())
            .field("albums", &self.device.albums.len())
            .field("artists", &self.device.artists.len())
            .field("genres", &self.device.genres.len())
            .field("playlists", &self.playlists.len())
            .finish()
    }
}

fn sum_duration<'a>(songs: impl IntoIterator<Item = &'a Song>) -> i64 {
    songs.into_iter().map(|s| s.duration_ms).sum()
}

impl Library {
    pub(crate) fn from_graph(graph: MusicGraph, store: Arc<dyn PlaylistStore>, naming: Naming) -> Library {
        let mut song_ids = HashMap::new();
        for (i, &v) in graph.song_order.iter().enumerate() {
            song_ids.insert(v, SongId(i as u32));
        }
        let mut album_ids = HashMap::new();
        for (i, &v) in graph.album_order.iter().enumerate() {
            album_ids.insert(v, AlbumId(i as u32));
        }
        let mut artist_ids = HashMap::new();
        for (i, &v) in graph.artist_order.iter().enumerate() {
            artist_ids.insert(v, ArtistId(i as u32));
        }
        let mut genre_ids = HashMap::new();
        for (i, &v) in graph.genre_order.iter().enumerate() {
            genre_ids.insert(v, GenreId(i as u32));
        }

        let songs: Vec<Song> = graph
            .song_order
            .iter()
            .map(|&v| {
                let sv = &graph.songs[v];
                let p = &sv.pre;
                Song {
                    uid: p.v363_uid,
                    v400_uid: p.v400_uid,
                    v401_uid: p.v401_uid,
                    music_brainz_id: p.music_brainz_id,
                    name: p.name.clone(),
                    track: p.track,
                    disc: p.disc.clone(),
                    date: p.date.clone(),
                    uri: p.uri.clone(),
                    path: p.path.clone(),
                    format: p.format.clone(),
                    size: p.size,
                    duration_ms: p.duration_ms,
                    bitrate_kbps: p.bitrate_kbps,
                    sample_rate_hz: p.sample_rate_hz,
                    replay_gain: p.replay_gain,
                    modified_ms: p.modified_ms,
                    added_ms: p.added_ms,
                    cover: p.cover.clone(),
                    album: album_ids[&sv.album],
                    artists: sv.artists.iter().map(|a| artist_ids[a]).collect(),
                    genres: sv.genres.iter().map(|g| genre_ids[g]).collect(),
                }
            })
            .collect();
        let song_of = |v: &usize| song_ids[v];

        let albums: Vec<Album> = graph
            .album_order
            .iter()
            .map(|&v| {
                let av = &graph.albums[v];
                let album_songs: Vec<SongId> = av.songs.iter().map(song_of).collect();
                let s = || album_songs.iter().map(|id| &songs[id.index()]);
                Album {
                    uid: av.pre.uid(),
                    music_brainz_id: av.pre.music_brainz_id,
                    name: av.pre.name.clone(),
                    release_type: av.pre.release_type,
                    dates: DateRange::from_dates(s().filter_map(|s| s.date.as_ref())),
                    covers: CoverCollection::from_covers(s().filter_map(|s| s.cover.as_ref())),
                    duration_ms: sum_duration(s()),
                    added_ms: s().map(|s| s.added_ms).min().unwrap_or(0),
                    artists: av.artists.iter().map(|a| artist_ids[a]).collect(),
                    songs: album_songs,
                }
            })
            .collect();

        let artists: Vec<Artist> = graph
            .artist_order
            .iter()
            .map(|&v| {
                let arv = &graph.artists[v];
                let artist_songs: Vec<SongId> = arv.songs.iter().map(song_of).collect();
                let explicit: Vec<AlbumId> = arv.albums.iter().map(|a| album_ids[a]).collect();
                let explicit_set: HashSet<AlbumId> = explicit.iter().copied().collect();
                let mut seen = HashSet::new();
                let implicit: Vec<AlbumId> = artist_songs
                    .iter()
                    .map(|s| songs[s.index()].album)
                    .filter(|a| !explicit_set.contains(a) && seen.insert(*a))
                    .collect();
                let song_covers: Vec<&Cover> =
                    artist_songs.iter().filter_map(|s| songs[s.index()].cover.as_ref()).collect();
                let covers = if song_covers.is_empty() {
                    CoverCollection::from_covers(explicit.iter().flat_map(|a| albums[a.index()].covers.covers()))
                } else {
                    CoverCollection::from_covers(song_covers)
                };
                Artist {
                    uid: arv.pre.uid(),
                    music_brainz_id: arv.pre.music_brainz_id,
                    name: arv.pre.name.clone(),
                    duration_ms: sum_duration(artist_songs.iter().map(|s| &songs[s.index()])),
                    songs: artist_songs,
                    explicit_albums: explicit,
                    implicit_albums: implicit,
                    genres: arv.genres.iter().map(|g| genre_ids[g]).collect(),
                    covers,
                }
            })
            .collect();

        let genres: Vec<Genre> = graph
            .genre_order
            .iter()
            .map(|&v| {
                let gv = &graph.genres[v];
                let genre_songs: Vec<SongId> = gv.songs.iter().map(song_of).collect();
                Genre {
                    uid: gv.pre.uid(),
                    name: gv.pre.name.clone(),
                    duration_ms: sum_duration(genre_songs.iter().map(|s| &songs[s.index()])),
                    covers: CoverCollection::from_covers(
                        genre_songs.iter().filter_map(|s| songs[s.index()].cover.as_ref()),
                    ),
                    songs: genre_songs,
                    artists: gv.artists.iter().map(|a| artist_ids[a]).collect(),
                }
            })
            .collect();

        let device = DeviceMusic {
            song_uids: songs.iter().enumerate().map(|(i, s)| (s.uid, SongId(i as u32))).collect(),
            v400_uids: songs.iter().enumerate().map(|(i, s)| (s.v400_uid, SongId(i as u32))).collect(),
            v401_uids: songs.iter().enumerate().map(|(i, s)| (s.v401_uid, SongId(i as u32))).collect(),
            album_uids: albums.iter().enumerate().map(|(i, a)| (a.uid, AlbumId(i as u32))).collect(),
            artist_uids: artists.iter().enumerate().map(|(i, a)| (a.uid, ArtistId(i as u32))).collect(),
            genre_uids: genres.iter().enumerate().map(|(i, g)| (g.uid, GenreId(i as u32))).collect(),
            paths: songs.iter().enumerate().map(|(i, s)| (s.path.clone(), SongId(i as u32))).collect(),
            songs,
            albums,
            artists,
            genres,
        };

        let playlists: Vec<Playlist> = graph
            .playlists
            .iter()
            .map(|pv| {
                let ids: Vec<SongId> = pv.songs.iter().flatten().map(song_of).collect();
                make_playlist(&device, pv.pre.uid, pv.pre.name.clone(), ids)
            })
            .collect();

        Library { device: Arc::new(device), playlists: Arc::new(playlists), store, naming }
    }

    /// All songs.
    pub fn songs(&self) -> &[Song] {
        &self.device.songs
    }
    /// All albums.
    pub fn albums(&self) -> &[Album] {
        &self.device.albums
    }
    /// All artists.
    pub fn artists(&self) -> &[Artist] {
        &self.device.artists
    }
    /// All genres.
    pub fn genres(&self) -> &[Genre] {
        &self.device.genres
    }
    /// All playlists.
    pub fn playlists(&self) -> &[Playlist] {
        &self.playlists
    }

    /// A song by id. Panics if the id is not from this library.
    pub fn song(&self, id: SongId) -> &Song {
        &self.device.songs[id.index()]
    }
    /// An album by id.
    pub fn album(&self, id: AlbumId) -> &Album {
        &self.device.albums[id.index()]
    }
    /// An artist by id.
    pub fn artist(&self, id: ArtistId) -> &Artist {
        &self.device.artists[id.index()]
    }
    /// A genre by id.
    pub fn genre(&self, id: GenreId) -> &Genre {
        &self.device.genres[id.index()]
    }

    /// An album's songs in the app's default order (`Sort.Mode.ByTrack`, ascending): by disc,
    /// then track, then name, with missing discs/tracks first. Other sort modes belong to the
    /// frontend.
    pub fn album_songs_by_track(&self, album: AlbumId) -> Vec<SongId> {
        let mut songs = self.album(album).songs.clone();
        songs.sort_by(|a, b| self.song(*a).name.compare(&self.song(*b).name));
        songs.sort_by_key(|a| self.song(*a).track);
        songs.sort_by(|a, b| self.song(*a).disc.cmp(&self.song(*b).disc));
        songs
    }

    /// Whether there are no songs.
    pub fn is_empty(&self) -> bool {
        self.device.songs.is_empty()
    }

    /// Find a song by UID, accepting the v4.0.0 and v4.0.1 compatibility UIDs too.
    pub fn find_song(&self, uid: &Uid) -> Option<SongId> {
        let d = &self.device;
        d.song_uids.get(uid).or_else(|| d.v400_uids.get(uid)).or_else(|| d.v401_uids.get(uid)).copied()
    }
    /// Find a song by path.
    pub fn find_song_by_path(&self, path: &Path) -> Option<SongId> {
        self.device.paths.get(path).copied()
    }
    /// Find an album by UID.
    pub fn find_album(&self, uid: &Uid) -> Option<AlbumId> {
        self.device.album_uids.get(uid).copied()
    }
    /// Find an artist by UID.
    pub fn find_artist(&self, uid: &Uid) -> Option<ArtistId> {
        self.device.artist_uids.get(uid).copied()
    }
    /// Find a genre by UID.
    pub fn find_genre(&self, uid: &Uid) -> Option<GenreId> {
        self.device.genre_uids.get(uid).copied()
    }
    /// Find a playlist by UID.
    pub fn find_playlist(&self, uid: &Uid) -> Option<&Playlist> {
        self.playlists.iter().find(|p| p.uid == *uid)
    }
    /// Find a playlist by exact raw name.
    pub fn find_playlist_by_name(&self, name: &str) -> Option<&Playlist> {
        self.playlists.iter().find(|p| p.name.raw() == Some(name))
    }
    /// Find any item by UID (dispatching on the UID's item kind).
    pub fn find(&self, uid: &Uid) -> Option<MusicRef> {
        match uid.item() {
            UidItem::Song => self.find_song(uid).map(MusicRef::Song),
            UidItem::Album => self.find_album(uid).map(MusicRef::Album),
            UidItem::Artist => self.find_artist(uid).map(MusicRef::Artist),
            UidItem::Genre => self.find_genre(uid).map(MusicRef::Genre),
            UidItem::Playlist => self.find_playlist(uid).map(|p| MusicRef::Playlist(p.uid)),
        }
    }

    /// The UIDs of songs, for persisting.
    fn song_uids(&self, songs: &[SongId]) -> Vec<Uid> {
        songs.iter().map(|s| self.song(*s).uid).collect()
    }

    fn with_playlists(&self, playlists: Vec<Playlist>) -> Library {
        Library {
            device: self.device.clone(),
            playlists: Arc::new(playlists),
            store: self.store.clone(),
            naming: self.naming,
        }
    }

    fn playlist_index(&self, uid: &Uid) -> io::Result<usize> {
        self.playlists.iter().position(|p| p.uid == *uid).ok_or_else(|| {
            io::Error::new(io::ErrorKind::NotFound, "playlist is not in this library")
        })
    }

    /// Create a playlist; returns the new library (with the playlist appended) and its UID.
    pub fn create_playlist(&self, name: &str, songs: &[SongId]) -> io::Result<(Library, Uid)> {
        let uid = self.store.create(name, &self.song_uids(songs))?;
        let mut list = (*self.playlists).clone();
        list.push(make_playlist(&self.device, uid, self.naming.known(name, None), songs.to_vec()));
        Ok((self.with_playlists(list), uid))
    }

    /// Rename a playlist.
    pub fn rename_playlist(&self, playlist: &Uid, name: &str) -> io::Result<Library> {
        let i = self.playlist_index(playlist)?;
        self.store.rename(playlist, name)?;
        let mut list = (*self.playlists).clone();
        let old = list.remove(i);
        list.push(make_playlist(&self.device, old.uid, self.naming.known(name, None), old.songs));
        Ok(self.with_playlists(list))
    }

    /// Append songs to a playlist.
    pub fn add_to_playlist(&self, playlist: &Uid, songs: &[SongId]) -> io::Result<Library> {
        let i = self.playlist_index(playlist)?;
        self.store.add(playlist, &self.song_uids(songs))?;
        let mut list = (*self.playlists).clone();
        let old = list.remove(i);
        let mut new_songs = old.songs;
        new_songs.extend_from_slice(songs);
        list.push(make_playlist(&self.device, old.uid, old.name, new_songs));
        Ok(self.with_playlists(list))
    }

    /// Replace a playlist's songs.
    pub fn rewrite_playlist(&self, playlist: &Uid, songs: &[SongId]) -> io::Result<Library> {
        let i = self.playlist_index(playlist)?;
        self.store.rewrite(playlist, &self.song_uids(songs))?;
        let mut list = (*self.playlists).clone();
        let old = list.remove(i);
        list.push(make_playlist(&self.device, old.uid, old.name, songs.to_vec()));
        Ok(self.with_playlists(list))
    }

    /// Delete a playlist.
    pub fn delete_playlist(&self, playlist: &Uid) -> io::Result<Library> {
        let i = self.playlist_index(playlist)?;
        self.store.delete(playlist)?;
        let mut list = (*self.playlists).clone();
        list.remove(i);
        Ok(self.with_playlists(list))
    }

    /// Whether `other` shares this library's device music (songs, albums, artists, genres)
    /// by identity: it is this library or was derived from it by playlist edits only. Cheap;
    /// for caches keyed on the library contents.
    pub fn shares_device_music(&self, other: &Library) -> bool {
        Arc::ptr_eq(&self.device, &other.device)
    }

    /// Whether `other` shares this library's playlists by identity (see
    /// [`Library::shares_device_music`]).
    pub fn shares_playlists(&self, other: &Library) -> bool {
        Arc::ptr_eq(&self.playlists, &other.playlists)
    }

    /// Whether the device music (songs, albums, artists, genres) differs from `other`'s,
    /// using the original's content equality (UIDs plus the underlying tag data).
    pub fn device_music_changed(&self, other: &Library) -> bool {
        if Arc::ptr_eq(&self.device, &other.device) {
            return false;
        }
        let a = &self.device;
        let b = &other.device;
        fn set<T: Eq + std::hash::Hash>(v: impl Iterator<Item = T>) -> HashSet<T> {
            v.collect()
        }
        let song_key = |l: &DeviceMusic, s: &Song| SongKey::new(l, s);
        set(a.songs.iter().map(|s| song_key(a, s))) != set(b.songs.iter().map(|s| song_key(b, s)))
            || set(a.albums.iter().map(|al| GroupKey::album(a, al)))
                != set(b.albums.iter().map(|al| GroupKey::album(b, al)))
            || set(a.artists.iter().map(|ar| GroupKey::artist(a, ar)))
                != set(b.artists.iter().map(|ar| GroupKey::artist(b, ar)))
            || set(a.genres.iter().map(|g| GroupKey::genre(a, g)))
                != set(b.genres.iter().map(|g| GroupKey::genre(b, g)))
    }

    /// Whether the playlists differ from `other`'s (names, UIDs or song lists).
    pub fn playlists_changed(&self, other: &Library) -> bool {
        let key = |l: &Library| -> HashSet<(Uid, Name, Vec<Uid>)> {
            l.playlists.iter().map(|p| (p.uid, p.name.clone(), l.song_uids(&p.songs))).collect()
        };
        key(self) != key(other)
    }
}

fn make_playlist(device: &DeviceMusic, uid: Uid, name: Name, songs: Vec<SongId>) -> Playlist {
    let s = || songs.iter().map(|id| &device.songs[id.index()]);
    Playlist {
        uid,
        name,
        duration_ms: sum_duration(s()),
        covers: CoverCollection::from_covers(s().filter_map(|s| s.cover.as_ref())),
        songs,
    }
}

/// Content identity of a song for change detection.
#[derive(PartialEq, Eq, Hash)]
struct SongKey {
    uid: Uid,
    name: Name,
    uri: String,
    modified_ms: i64,
    cover: Option<String>,
    album: Uid,
    artists: Vec<Uid>,
    genres: Vec<Uid>,
}

impl SongKey {
    fn new(l: &DeviceMusic, s: &Song) -> Self {
        SongKey {
            uid: s.uid,
            name: s.name.clone(),
            uri: s.uri.clone(),
            modified_ms: s.modified_ms,
            cover: s.cover.as_ref().map(|c| c.id().to_owned()),
            album: l.albums[s.album.index()].uid,
            artists: s.artists.iter().map(|a| l.artists[a.index()].uid).collect(),
            genres: s.genres.iter().map(|g| l.genres[g.index()].uid).collect(),
        }
    }
}

/// Content identity of a parent item: UID, name and song set.
#[derive(PartialEq, Eq, Hash)]
struct GroupKey {
    uid: Uid,
    name: Name,
    songs: Vec<Uid>,
}

impl GroupKey {
    fn of(l: &DeviceMusic, uid: Uid, name: &Name, songs: &[SongId]) -> Self {
        let mut s: Vec<Uid> = songs.iter().map(|s| l.songs[s.index()].uid).collect();
        s.sort();
        GroupKey { uid, name: name.clone(), songs: s }
    }
    fn album(l: &DeviceMusic, a: &Album) -> Self {
        Self::of(l, a.uid, &a.name, &a.songs)
    }
    fn artist(l: &DeviceMusic, a: &Artist) -> Self {
        Self::of(l, a.uid, &a.name, &a.songs)
    }
    fn genre(l: &DeviceMusic, g: &Genre) -> Self {
        Self::of(l, g.uid, &g.name, &g.songs)
    }
}
