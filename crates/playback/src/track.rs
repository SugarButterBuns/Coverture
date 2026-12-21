//! The playable item abstraction ([`Track`]) and the "parent" a queue was played from.
//!
//! `playback` does not know about the music library. The app layer adapts its library songs into a
//! type implementing [`Track`], and describes what a queue was created from with a [`Parent`].

use std::io::{self, Read, Seek};
use std::sync::Arc;

/// A readable, seekable byte source for a track's audio file.
///
/// Implemented for [`std::fs::File`] and [`std::io::Cursor`]. On Android the platform layer
/// typically wraps a file descriptor obtained from `ContentResolver.openFileDescriptor`.
pub trait MediaSource: Read + Seek + Send + Sync {
    /// The total length of the source in bytes, if known.
    fn byte_len(&self) -> Option<u64>;

    /// Whether [`Seek`] is supported. Defaults to `true`.
    fn is_seekable(&self) -> bool {
        true
    }
}

impl MediaSource for std::fs::File {
    fn byte_len(&self) -> Option<u64> {
        self.metadata().ok().map(|m| m.len())
    }

    fn is_seekable(&self) -> bool {
        self.metadata().map(|m| m.is_file()).unwrap_or(false)
    }
}

impl<T: AsRef<[u8]> + Send + Sync> MediaSource for io::Cursor<T> {
    fn byte_len(&self) -> Option<u64> {
        Some(self.get_ref().as_ref().len() as u64)
    }
}

/// How to open a track's audio data. This is the part of [`Track`] the decoding engine (and a
/// [`FallbackDecoder`](crate::engine::FallbackDecoder)) needs.
pub trait TrackMedia: Send + Sync {
    /// A URI identifying the audio file (on Android, the `content://` URI of the song; on desktop,
    /// usually a filesystem path). Used for logging and by fallback decoders that open media
    /// themselves.
    fn uri(&self) -> &str;

    /// The MIME type of the file, if known (e.g. `audio/flac`). Used as a probing hint.
    fn mime_type(&self) -> Option<&str> {
        None
    }

    /// The file extension (without the dot), if known. Used as a probing hint. Defaults to the
    /// extension at the end of [`uri`](Self::uri).
    fn extension(&self) -> Option<&str> {
        let uri = self.uri();
        let name = uri.rsplit(['/', '\\']).next().unwrap_or(uri);
        let (_, ext) = name.rsplit_once('.')?;
        (!ext.is_empty() && ext.len() <= 5).then_some(ext)
    }

    /// Open the audio data for reading. May be called several times for the same track (e.g. when
    /// a track is pre-opened for gapless playback and later re-opened).
    fn open(&self) -> io::Result<Box<dyn MediaSource>>;
}

/// ReplayGain adjustments of a track, in decibels. Mirrors musikr's `ReplayGainAdjustment`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ReplayGainAdjustment {
    /// The track gain in dB, if tagged.
    pub track: Option<f32>,
    /// The album gain in dB, if tagged.
    pub album: Option<f32>,
}

/// A playable song, as seen by the playback layer.
///
/// Two tracks are considered the same song when their [`uid`](Self::uid)s are equal (this mirrors
/// `Song` equality in the original app, which is UID based).
pub trait Track: TrackMedia + Send + Sync + 'static {
    /// The song's `Music.UID` in its string form. Used for persistence and identity.
    fn uid(&self) -> &str;

    /// The duration of the song in milliseconds, as known by the library. Used to clamp the
    /// reported position (like the `durationMs` media item extra in the original).
    fn duration_ms(&self) -> u64;

    /// The song's ReplayGain adjustments.
    fn replay_gain(&self) -> ReplayGainAdjustment;

    /// The UID of the album the song belongs to. Used by the "dynamic" ReplayGain mode, which uses
    /// album gain only while playing from that album.
    fn album_uid(&self) -> Option<&str>;
}

/// The kind of a [`Parent`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ParentKind {
    /// An album.
    Album,
    /// An artist.
    Artist,
    /// A genre.
    Genre,
    /// A user playlist.
    Playlist,
}

/// The music parent a queue is being played from (`MusicParent` in the original). `None` wherever a
/// parent is optional means "all songs" or an arbitrary list of songs.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Parent {
    /// The parent's `Music.UID` string.
    pub uid: String,
    /// What kind of parent this is.
    pub kind: ParentKind,
}

impl Parent {
    /// Create a new parent reference.
    pub fn new(uid: impl Into<String>, kind: ParentKind) -> Self {
        Self { uid: uid.into(), kind }
    }
}

/// Whether two optional tracks refer to the same song (UID equality).
pub(crate) fn same_track<T: Track>(a: &Arc<T>, b: &Arc<T>) -> bool {
    Arc::ptr_eq(a, b) || a.uid() == b.uid()
}
