//! Glue between musikr songs and the playback engine: the [`SongTrack`] adapter, the
//! [`PlaybackHost`] implementation and the playback command factory
//! (`PlaybackCommandFactoryImpl`).

use std::io;
use std::sync::Arc;

use musikr::{AlbumId, ArtistId, GenreId, Library, MusicRef, Song, SongId, Uid};
use playback::{
    MediaSource, Parent, ParentKind, PlaySong, PlaybackCommand, PlaybackHost, ReplayGainAdjustment, ShuffleMode,
    Track, TrackMedia,
};

use crate::music::MusicRepository;
use crate::platform::{MediaOpener, Platform};
use crate::settings::{AppSettings, ListSortKey};

/// A library song as a playable [`Track`]. Holds the library snapshot it came from, so display
/// data stays available even after the library is replaced.
pub struct SongTrack {
    library: Library,
    id: SongId,
    uid: String,
    album_uid: String,
    mime: String,
    opener: Arc<dyn MediaOpener>,
}

impl std::fmt::Debug for SongTrack {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "SongTrack({})", self.uid)
    }
}

impl SongTrack {
    /// Wrap a song.
    pub fn new(library: &Library, id: SongId, opener: Arc<dyn MediaOpener>) -> Arc<Self> {
        let song = library.song(id);
        Arc::new(SongTrack {
            uid: song.uid.to_string(),
            album_uid: library.album(song.album).uid.to_string(),
            mime: song.format.mime_type().to_owned(),
            library: library.clone(),
            id,
            opener,
        })
    }

    /// The library snapshot.
    pub fn library(&self) -> &Library {
        &self.library
    }

    /// The song id in [`library`](Self::library).
    pub fn id(&self) -> SongId {
        self.id
    }

    /// The song.
    pub fn song(&self) -> &Song {
        self.library.song(self.id)
    }

    /// The parsed UID.
    pub fn music_uid(&self) -> Uid {
        self.song().uid
    }
}

impl TrackMedia for SongTrack {
    fn uri(&self) -> &str {
        &self.song().uri
    }
    fn mime_type(&self) -> Option<&str> {
        Some(&self.mime)
    }
    fn extension(&self) -> Option<&str> {
        let name = self.song().path.name()?;
        let (_, ext) = name.rsplit_once('.')?;
        (!ext.is_empty()).then_some(ext)
    }
    fn open(&self) -> io::Result<Box<dyn MediaSource>> {
        self.opener.open_media(self.uri())
    }
}

impl Track for SongTrack {
    fn uid(&self) -> &str {
        &self.uid
    }
    fn duration_ms(&self) -> u64 {
        self.song().duration_ms.max(0) as u64
    }
    fn replay_gain(&self) -> ReplayGainAdjustment {
        let rg = self.song().replay_gain;
        ReplayGainAdjustment { track: rg.track, album: rg.album }
    }
    fn album_uid(&self) -> Option<&str> {
        Some(&self.album_uid)
    }
}

/// A music parent reference used by playback commands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ParentRef {
    /// An album.
    Album(AlbumId),
    /// An artist.
    Artist(ArtistId),
    /// A genre.
    Genre(GenreId),
    /// A playlist.
    Playlist(Uid),
}

impl ParentRef {
    /// The playback-layer parent.
    pub fn to_parent(self, lib: &Library) -> Parent {
        match self {
            ParentRef::Album(a) => Parent::new(lib.album(a).uid.to_string(), ParentKind::Album),
            ParentRef::Artist(a) => Parent::new(lib.artist(a).uid.to_string(), ParentKind::Artist),
            ParentRef::Genre(g) => Parent::new(lib.genre(g).uid.to_string(), ParentKind::Genre),
            ParentRef::Playlist(p) => Parent::new(p.to_string(), ParentKind::Playlist),
        }
    }

    /// Resolve a playback-layer parent against a library.
    pub fn from_parent(parent: &Parent, lib: &Library) -> Option<ParentRef> {
        let uid = Uid::parse(&parent.uid)?;
        match lib.find(&uid)? {
            MusicRef::Album(a) => Some(ParentRef::Album(a)),
            MusicRef::Artist(a) => Some(ParentRef::Artist(a)),
            MusicRef::Genre(g) => Some(ParentRef::Genre(g)),
            MusicRef::Playlist(p) => Some(ParentRef::Playlist(p)),
            MusicRef::Song(_) => None,
        }
    }
}

/// Builds playback commands like `PlaybackCommandFactoryImpl`.
#[derive(Clone)]
pub struct CommandFactory {
    library: Library,
    settings: AppSettings,
    opener: Arc<dyn MediaOpener>,
    currently_shuffled: bool,
}

impl CommandFactory {
    /// A factory over a library snapshot. `currently_shuffled` resolves [`ShuffleMode::Implicit`].
    pub fn new(library: Library, settings: AppSettings, opener: Arc<dyn MediaOpener>, currently_shuffled: bool) -> Self {
        CommandFactory { library, settings, opener, currently_shuffled }
    }

    fn shuffled(&self, mode: ShuffleMode) -> bool {
        mode.resolve(self.settings.playback().keep_shuffle, self.currently_shuffled)
    }

    fn tracks(&self, songs: &[SongId]) -> Vec<Arc<SongTrack>> {
        songs.iter().map(|s| SongTrack::new(&self.library, *s, self.opener.clone())).collect()
    }

    fn new_command(
        &self,
        song: Option<SongId>,
        parent: Option<ParentRef>,
        queue: &[SongId],
        mode: ShuffleMode,
    ) -> Option<PlaybackCommand<SongTrack>> {
        let tracks = self.tracks(queue);
        let song = song.and_then(|s| tracks.iter().find(|t| t.id == s).cloned());
        PlaybackCommand::new(song, parent.map(|p| p.to_parent(&self.library)), tracks, self.shuffled(mode))
    }

    /// Play a song in the way `with` describes. `None` means the user must pick a parent first
    /// (`PlayFromArtist` / `PlayFromGenre` decisions) or the command was invalid.
    pub fn play_song(&self, song: SongId, with: &PlaySong<ParentRef>, mode: ShuffleMode) -> Option<PlaybackCommand<SongTrack>> {
        match with {
            PlaySong::FromAll => self.song_from_all(song, mode),
            PlaySong::FromAlbum => self.song_from_album(song, mode),
            PlaySong::FromArtist(p) => self.song_from_artist(song, p.and_then(as_artist), mode),
            PlaySong::FromGenre(p) => self.song_from_genre(song, p.and_then(as_genre), mode),
            PlaySong::FromPlaylist(p) => match p {
                ParentRef::Playlist(uid) => self.song_from_playlist(song, uid, mode),
                _ => None,
            },
            PlaySong::ByItself => self.song(song, mode),
        }
    }

    /// The song by itself.
    pub fn song(&self, song: SongId, mode: ShuffleMode) -> Option<PlaybackCommand<SongTrack>> {
        self.new_command(Some(song), None, &[song], mode)
    }

    /// The song from all songs (sorted with the songs list sort).
    pub fn song_from_all(&self, song: SongId, mode: ShuffleMode) -> Option<PlaybackCommand<SongTrack>> {
        let queue = self.all_songs();
        self.new_command(Some(song), None, &queue, mode)
    }

    /// The song from its album.
    pub fn song_from_album(&self, song: SongId, mode: ShuffleMode) -> Option<PlaybackCommand<SongTrack>> {
        let album = self.library.song(song).album;
        self.album_impl(Some(song), album, mode)
    }

    /// The song from an artist; with no artist given, the song's only artist (or `None` if it
    /// has several).
    pub fn song_from_artist(&self, song: SongId, artist: Option<ArtistId>, mode: ShuffleMode) -> Option<PlaybackCommand<SongTrack>> {
        let artists = &self.library.song(song).artists;
        let artist = match artist {
            Some(a) => a,
            None if artists.len() == 1 => artists[0],
            None => return None,
        };
        self.artist_impl(Some(song), artist, mode)
    }

    /// The song from a genre; with no genre given, the song's only genre (or `None`).
    pub fn song_from_genre(&self, song: SongId, genre: Option<GenreId>, mode: ShuffleMode) -> Option<PlaybackCommand<SongTrack>> {
        let genres = &self.library.song(song).genres;
        let genre = match genre {
            Some(g) => g,
            None if genres.len() == 1 => genres[0],
            None => return None,
        };
        self.genre_impl(Some(song), genre, mode)
    }

    /// The song from a playlist (in playlist order).
    pub fn song_from_playlist(&self, song: SongId, playlist: &Uid, mode: ShuffleMode) -> Option<PlaybackCommand<SongTrack>> {
        let p = self.library.find_playlist(playlist)?;
        self.new_command(Some(song), Some(ParentRef::Playlist(*playlist)), &p.songs.clone(), mode)
    }

    /// All songs.
    pub fn all(&self, mode: ShuffleMode) -> Option<PlaybackCommand<SongTrack>> {
        let queue = self.all_songs();
        self.new_command(None, None, &queue, mode)
    }

    /// Arbitrary songs.
    pub fn songs(&self, songs: &[SongId], mode: ShuffleMode) -> Option<PlaybackCommand<SongTrack>> {
        self.new_command(None, None, songs, mode)
    }

    /// An album.
    pub fn album(&self, album: AlbumId, mode: ShuffleMode) -> Option<PlaybackCommand<SongTrack>> {
        self.album_impl(None, album, mode)
    }

    /// An artist.
    pub fn artist(&self, artist: ArtistId, mode: ShuffleMode) -> Option<PlaybackCommand<SongTrack>> {
        self.artist_impl(None, artist, mode)
    }

    /// A genre.
    pub fn genre(&self, genre: GenreId, mode: ShuffleMode) -> Option<PlaybackCommand<SongTrack>> {
        self.genre_impl(None, genre, mode)
    }

    /// A playlist.
    pub fn playlist(&self, playlist: &Uid, mode: ShuffleMode) -> Option<PlaybackCommand<SongTrack>> {
        let p = self.library.find_playlist(playlist)?;
        self.new_command(None, Some(ParentRef::Playlist(*playlist)), &p.songs.clone(), mode)
    }

    /// Songs of the library in the home songs order.
    pub fn all_songs(&self) -> Vec<SongId> {
        let all: Vec<SongId> = (0..self.library.songs().len() as u32).map(SongId).collect();
        self.settings.sort(ListSortKey::Songs).sorted_songs(&self.library, &all)
    }

    /// An album's songs in the album detail order.
    pub fn album_songs(&self, album: AlbumId) -> Vec<SongId> {
        self.settings.sort(ListSortKey::AlbumSongs).sorted_songs(&self.library, &self.library.album(album).songs)
    }

    /// An artist's songs in the artist detail order.
    pub fn artist_songs(&self, artist: ArtistId) -> Vec<SongId> {
        self.settings.sort(ListSortKey::ArtistSongs).sorted_songs(&self.library, &self.library.artist(artist).songs)
    }

    /// A genre's songs in the genre detail order.
    pub fn genre_songs(&self, genre: GenreId) -> Vec<SongId> {
        self.settings.sort(ListSortKey::GenreSongs).sorted_songs(&self.library, &self.library.genre(genre).songs)
    }

    fn album_impl(&self, song: Option<SongId>, album: AlbumId, mode: ShuffleMode) -> Option<PlaybackCommand<SongTrack>> {
        let queue = self.album_songs(album);
        self.new_command(song, Some(ParentRef::Album(album)), &queue, mode)
    }

    fn artist_impl(&self, song: Option<SongId>, artist: ArtistId, mode: ShuffleMode) -> Option<PlaybackCommand<SongTrack>> {
        let queue = self.artist_songs(artist);
        self.new_command(song, Some(ParentRef::Artist(artist)), &queue, mode)
    }

    fn genre_impl(&self, song: Option<SongId>, genre: GenreId, mode: ShuffleMode) -> Option<PlaybackCommand<SongTrack>> {
        let queue = self.genre_songs(genre);
        self.new_command(song, Some(ParentRef::Genre(genre)), &queue, mode)
    }

    /// Tracks for songs (for play next / add to queue).
    pub fn tracks_for(&self, songs: &[SongId]) -> Vec<Arc<SongTrack>> {
        self.tracks(songs)
    }
}

fn as_artist(p: ParentRef) -> Option<ArtistId> {
    match p {
        ParentRef::Artist(a) => Some(a),
        _ => None,
    }
}

fn as_genre(p: ParentRef) -> Option<GenreId> {
    match p {
        ParentRef::Genre(g) => Some(g),
        _ => None,
    }
}

/// The [`PlaybackHost`] backed by the music repository.
pub struct LibraryHost {
    music: MusicRepository,
    settings: AppSettings,
    platform: Arc<dyn Platform>,
    opener: Arc<dyn MediaOpener>,
}

impl LibraryHost {
    /// Create the host.
    pub fn new(music: MusicRepository, settings: AppSettings, platform: Arc<dyn Platform>) -> Self {
        let opener = platform.media_opener();
        LibraryHost { music, settings, platform, opener }
    }

    fn factory(&self, shuffled: bool) -> Option<CommandFactory> {
        Some(CommandFactory::new(self.music.library()?, self.settings.clone(), self.opener.clone(), shuffled))
    }
}

impl PlaybackHost<SongTrack> for LibraryHost {
    fn library_ready(&self) -> bool {
        self.music.library().is_some_and(|l| !l.is_empty())
    }

    fn resolve_track(&self, uid: &str) -> Option<Arc<SongTrack>> {
        let library = self.music.library()?;
        let id = library.find_song(&Uid::parse(uid)?)?;
        Some(SongTrack::new(&library, id, self.opener.clone()))
    }

    fn resolve_parent(&self, uid: &str) -> Option<Parent> {
        let library = self.music.library()?;
        let parent = ParentRef::from_parent(&Parent::new(uid, ParentKind::Album), &library)?;
        Some(parent.to_parent(&library))
    }

    fn shuffle_all(&self) -> Option<PlaybackCommand<SongTrack>> {
        self.factory(false)?.all(ShuffleMode::On)
    }

    fn open_uri(&self, uri: &str, shuffled: bool) -> Option<PlaybackCommand<SongTrack>> {
        let library = self.music.library()?;
        let (name, size) = self.platform.query_openable(uri)?;
        let song = (0..library.songs().len() as u32)
            .map(SongId)
            .find(|s| library.song(*s).path.name() == Some(name.as_str()) && library.song(*s).size == size)?;
        // `shuffled` is the already-resolved implicit shuffle mode.
        let factory = self.factory(shuffled)?;
        factory.song_from_all(song, ShuffleMode::Implicit)
    }
}
