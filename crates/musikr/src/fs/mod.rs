//! The file system model and the platform abstraction for finding and opening music files.
//!
//! # What a platform must provide
//!
//! - An [`Explorer`] that lists audio files. Two generic implementations are provided:
//!   [`saf::SafExplorer`] (Storage Access Framework mode; the platform implements
//!   [`saf::DocumentProvider`]) and [`mediastore::MediaStoreExplorer`] (MediaStore mode; the
//!   platform implements [`mediastore::MediaStoreProvider`] and [`VolumeManager`]). The desktop
//!   implementation in [`std_fs`] reuses the SAF walker over `std::fs`.
//! - A [`FileOpener`] that opens a file URI for reading (`Read + Seek + Send`).
//!
//! # Model
//!
//! A [`Path`] is a [`Volume`] plus [`Components`] relative to that volume's root, mirroring the
//! Kotlin `Path`/`Volume`/`Components` classes (M3U path resolution and folder exclusion depend
//! on these exact semantics).

pub mod documents;
pub mod mediastore;
pub mod saf;
pub mod std_fs;

use std::fmt;
use std::hash::{Hash, Hasher};
use std::io::{self, Read, Seek, Write};
use std::sync::Arc;

/// Path components relative to a volume root (`Components.kt`). Never contains empty parts.
#[derive(Clone, PartialEq, Eq, Hash, Default, PartialOrd, Ord)]
pub struct Components(Vec<String>);

impl fmt::Debug for Components {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}", self.unix_string())
    }
}

impl fmt::Display for Components {
    /// The unix form (`a/b/c`), like the Kotlin `toString`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.unix_string())
    }
}

impl Components {
    /// The empty (root) components.
    pub fn root() -> Self {
        Components(Vec::new())
    }

    /// Build from parts. Empty parts are dropped.
    pub fn from_parts<S: Into<String>>(parts: impl IntoIterator<Item = S>) -> Self {
        Components(parts.into_iter().map(Into::into).filter(|s: &String| !s.is_empty()).collect())
    }

    /// Parse a `/`-separated path (leading/trailing slashes ignored).
    pub fn parse_unix(path: &str) -> Self {
        Self::from_parts(path.trim_matches('/').split('/'))
    }

    /// Parse a `\`-separated path. (Like the original, only `/` is trimmed from the ends.)
    pub fn parse_windows(path: &str) -> Self {
        Self::from_parts(path.trim_matches('/').split('\\'))
    }

    /// The parts.
    pub fn parts(&self) -> &[String] {
        &self.0
    }

    /// Number of parts.
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Whether this is the root.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The last part.
    pub fn name(&self) -> Option<&str> {
        self.0.last().map(String::as_str)
    }

    /// `a/b/c`.
    pub fn unix_string(&self) -> String {
        self.0.join("/")
    }

    /// `a\b\c`.
    pub fn windows_string(&self) -> String {
        self.0.join("\\")
    }

    /// Everything but the last part.
    pub fn parent(&self) -> Self {
        let mut v = self.0.clone();
        v.pop();
        Components(v)
    }

    /// Append a name (with surrounding `/` trimmed); an empty name returns `self` unchanged.
    pub fn child(&self, name: &str) -> Self {
        if name.is_empty() {
            return self.clone();
        }
        let mut v = self.0.clone();
        v.push(name.trim_matches('/').to_owned());
        Components(v)
    }

    /// Append other components.
    pub fn child_components(&self, other: &Components) -> Self {
        let mut v = self.0.clone();
        v.extend(other.0.iter().cloned());
        Components(v)
    }

    /// Drop the first `n` parts.
    pub fn depth(&self, n: usize) -> Self {
        Components(self.0.iter().skip(n).cloned().collect())
    }

    /// Whether `other` is equal to or below these components.
    pub fn contains(&self, other: &Components) -> bool {
        other.0.len() >= self.0.len() && other.0[..self.0.len()] == self.0[..]
    }

    /// `other` with these components' prefix removed.
    pub fn containing(&self, other: &Components) -> Self {
        other.depth(self.0.len())
    }
}

/// What kind of volume a [`Volume`] is.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum VolumeKind {
    /// The primary (internal) shared storage.
    Internal,
    /// Removable storage, identified by its filesystem UUID (lowercase on Android).
    External {
        /// The volume UUID, if known.
        id: Option<String>,
    },
    /// A location only reachable through a content URI (no file system path).
    ThirdParty {
        /// The tree/document URI.
        uri: String,
    },
}

/// A storage volume (`Volume.kt`).
#[derive(Clone, Debug)]
pub struct Volume {
    /// The kind of volume.
    pub kind: VolumeKind,
    /// The MediaStore volume name (`external_primary`, or the lowercase UUID), if any.
    pub media_store_name: Option<String>,
    /// The absolute location of the volume root in the file system (e.g. `storage/emulated/0`),
    /// if known.
    pub components: Option<Components>,
    /// A user-visible description ("Internal shared storage", "SDCARD"), used when resolving a
    /// path for display.
    pub description: String,
}

impl PartialEq for Volume {
    fn eq(&self, other: &Self) -> bool {
        self.kind == other.kind
            && self.media_store_name == other.media_store_name
            && self.components == other.components
    }
}
impl Eq for Volume {}
impl Hash for Volume {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.kind.hash(state);
        self.media_store_name.hash(state);
        self.components.hash(state);
    }
}

impl Volume {
    /// A volume for a location that has no file system path (`Volume.ThirdParty`).
    pub fn third_party(uri: impl Into<String>) -> Self {
        let uri = uri.into();
        Volume {
            kind: VolumeKind::ThirdParty { uri: uri.clone() },
            media_store_name: None,
            components: None,
            description: uri,
        }
    }

    /// The display name of the volume (`resolveName`).
    pub fn resolve_name(&self) -> &str {
        &self.description
    }

    /// The volume id for external volumes.
    pub fn id(&self) -> Option<&str> {
        match &self.kind {
            VolumeKind::External { id } => id.as_deref(),
            _ => None,
        }
    }
}

/// A path on a volume.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct Path {
    /// The volume.
    pub volume: Arc<Volume>,
    /// Components relative to the volume root.
    pub components: Components,
}

impl fmt::Debug for Path {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Path({}:{})", self.volume.description, self.components)
    }
}

impl Path {
    /// Construct a path.
    pub fn new(volume: Arc<Volume>, components: Components) -> Self {
        Path { volume, components }
    }

    /// The file/directory name (last component).
    pub fn name(&self) -> Option<&str> {
        self.components.name()
    }

    /// The containing directory.
    pub fn directory(&self) -> Path {
        Path::new(self.volume.clone(), self.components.parent())
    }

    /// A child of this path.
    pub fn file(&self, name: &str) -> Path {
        Path::new(self.volume.clone(), self.components.child(name))
    }

    /// A display string: `<volume description>/<components>`.
    pub fn resolve(&self) -> String {
        format!("{}/{}", self.volume.resolve_name(), self.components)
    }
}

/// The audio format of a song (`Format.kt`).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Format {
    /// MPEG-1/2 Layer III.
    Mpeg3,
    /// An MPEG-4 container, with the codec if known.
    Mpeg4(Option<Box<Format>>),
    /// AAC.
    Aac,
    /// Apple Lossless.
    Alac,
    /// An Ogg container, with the codec if known.
    Ogg(Option<Box<Format>>),
    /// Opus.
    Opus,
    /// Vorbis.
    Vorbis,
    /// FLAC.
    Flac,
    /// WAV.
    Wav,
    /// Something else, identified by its MIME type.
    Unknown(String),
}

impl Format {
    /// The format's MIME type.
    pub fn mime_type(&self) -> &str {
        match self {
            Format::Mpeg3 => "audio/mpeg",
            Format::Mpeg4(_) => "audio/mp4",
            Format::Aac => "audio/aac",
            Format::Alac => "audio/alac",
            Format::Ogg(_) => "audio/ogg",
            Format::Opus => "audio/opus",
            Format::Vorbis => "audio/vorbis",
            Format::Flac => "audio/flac",
            Format::Wav => "audio/wav",
            Format::Unknown(m) => m,
        }
    }

    /// For unknown formats, the uppercase file extension for the MIME type (Android's
    /// `MimeTypeMap`, approximated with a table of common audio types).
    pub fn unknown_extension(&self) -> Option<String> {
        let Format::Unknown(mime) = self else { return None };
        let ext = match mime.as_str() {
            "audio/x-ms-wma" => "wma",
            "audio/x-matroska" => "mka",
            "audio/webm" => "webm",
            "audio/x-aiff" | "audio/aiff" => "aif",
            "audio/midi" | "audio/x-midi" => "mid",
            "audio/amr" => "amr",
            "audio/x-wavpack" => "wv",
            "audio/x-ape" | "audio/ape" => "ape",
            "audio/x-musepack" => "mpc",
            "audio/x-mpegurl" | "audio/mpegurl" => "m3u",
            "audio/x-flac" => "flac",
            _ => return None,
        };
        Some(ext.to_uppercase())
    }

    fn codec(mime: &str) -> Option<Format> {
        Some(match mime {
            "audio/mpeg" | "audio/mp3" => Format::Mpeg3,
            "audio/aac" | "audio/aacp" | "audio/3gpp" | "audio/3gpp2" => Format::Aac,
            "audio/alac" => Format::Alac,
            "audio/opus" => Format::Opus,
            "audio/vorbis" => Format::Vorbis,
            "audio/flac" => Format::Flac,
            "audio/wav" | "audio/raw" | "audio/x-wav" | "audio/vnd.wave" | "audio/wave" => {
                Format::Wav
            }
            _ => return None,
        })
    }

    fn wrap(container: &str, format: Option<Format>) -> Option<Format> {
        match container {
            "audio/mp4" | "audio/mp4a-latm" | "audio/mpeg4-generic" => {
                Some(Format::Mpeg4(format.map(Box::new)))
            }
            "audio/ogg" | "application/ogg" | "application/x-ogg" => {
                Some(Format::Ogg(format.map(Box::new)))
            }
            _ => format,
        }
    }

    /// `Format.infer(containerMimeType, codecMimeType)`: the container MIME type comes from the
    /// file system, the codec MIME type from metadata extraction.
    pub fn infer(container_mime: &str, codec_mime: &str) -> Format {
        if let Some(codec) = Self::codec(codec_mime) {
            return Self::wrap(container_mime, Some(codec.clone())).unwrap_or(codec);
        }
        if let Some(f) = Self::codec(container_mime) {
            return f;
        }
        Self::wrap(container_mime, None).unwrap_or_else(|| Format::Unknown(container_mime.into()))
    }
}

/// When a file was added to the device, possibly resolved lazily (it can be expensive in SAF
/// mode, so the pipeline only resolves it for files that actually need extraction).
#[derive(Clone)]
pub enum AddedMs {
    /// Known up front (e.g. from MediaStore).
    Known(i64),
    /// Not available.
    Unknown,
    /// Resolved on demand.
    Lazy(Arc<dyn Fn() -> Option<i64> + Send + Sync>),
}

impl AddedMs {
    /// Resolve the value.
    pub fn resolve(&self) -> Option<i64> {
        match self {
            AddedMs::Known(v) => Some(*v),
            AddedMs::Unknown => None,
            AddedMs::Lazy(f) => f(),
        }
    }
}

impl fmt::Debug for AddedMs {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AddedMs::Known(v) => write!(f, "Known({v})"),
            AddedMs::Unknown => f.write_str("Unknown"),
            AddedMs::Lazy(_) => f.write_str("Lazy"),
        }
    }
}

/// An entry of a [`Directory`] listing (used to find folder cover art).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DirectoryChild {
    /// The child's URI.
    pub uri: String,
    /// The child's path.
    pub path: Path,
    /// The child's MIME type.
    pub mime_type: String,
}

/// A fully listed directory.
#[derive(Clone, Debug)]
pub struct Directory {
    /// The directory URI, if any.
    pub uri: Option<String>,
    /// The directory path.
    pub path: Path,
    /// The (non-directory) files in the directory, in listing order.
    pub children: Vec<DirectoryChild>,
}

/// A file found by an [`Explorer`] (`File` in the original).
#[derive(Clone, Debug)]
pub struct DeviceFile {
    /// The URI used to open the file and as the cache key.
    pub uri: String,
    /// The file path.
    pub path: Path,
    /// When the file was added.
    pub added_ms: AddedMs,
    /// Last modification time in milliseconds; changes invalidate the cache.
    pub modified_ms: i64,
    /// The MIME type reported by the platform (`audio/*` if unknown).
    pub mime_type: String,
    /// File size in bytes.
    pub size: i64,
    /// The containing directory listing, if the explorer has one (SAF and desktop do; MediaStore
    /// does not, so folder covers are unavailable in MediaStore mode, as in the original).
    pub parent: Option<Arc<Directory>>,
}

/// Receives files from an [`Explorer`]. Implementations are called from several threads.
pub trait ExploreSink: Sync {
    /// A file was found.
    fn file(&self, file: DeviceFile);
    /// Whether exploration should stop early.
    fn is_cancelled(&self) -> bool {
        false
    }
}

/// Finds music files (`FS.kt`).
pub trait Explorer: Send + Sync {
    /// Explore all configured locations, sending every file found to `sink`. Should return
    /// promptly once `sink.is_cancelled()` turns true.
    fn explore(&self, sink: &dyn ExploreSink) -> io::Result<()>;
}

/// `Read + Seek + Send`, object safe.
pub trait ReadSeek: Read + Seek + Send {}
impl<T: Read + Seek + Send> ReadSeek for T {}

/// Opens files by URI. On Android this goes through `ContentResolver.openFileDescriptor`; the
/// desktop implementation ([`std_fs::StdFileOpener`]) treats URIs as file paths.
pub trait FileOpener: Send + Sync {
    /// Open a file for reading.
    fn open(&self, uri: &str) -> io::Result<Box<dyn ReadSeek>>;

    /// Open (create or truncate) a file for writing; used for playlist export. Defaults to
    /// unsupported.
    fn create(&self, uri: &str) -> io::Result<Box<dyn Write + Send>> {
        let _ = uri;
        Err(io::Error::new(io::ErrorKind::Unsupported, "writing is not supported"))
    }
}

/// Lists the storage volumes of the device (`VolumeManager.kt`, Android `StorageManager`).
pub trait VolumeManager: Send + Sync {
    /// The primary (internal) volume.
    fn internal_volume(&self) -> Arc<Volume>;
    /// All volumes, internal and external.
    fn volumes(&self) -> Vec<Arc<Volume>>;
}

/// A [`VolumeManager`] over a fixed list of volumes (desktop, tests).
#[derive(Clone, Debug)]
pub struct StaticVolumes {
    /// The primary volume.
    pub internal: Arc<Volume>,
    /// All volumes (should include `internal`).
    pub all: Vec<Arc<Volume>>,
}

impl VolumeManager for StaticVolumes {
    fn internal_volume(&self) -> Arc<Volume> {
        self.internal.clone()
    }
    fn volumes(&self) -> Vec<Arc<Volume>> {
        self.all.clone()
    }
}

/// MIME type of a document that is a directory (`DocumentsContract.Document.MIME_TYPE_DIR`).
pub const MIME_TYPE_DIR: &str = "vnd.android.document/directory";

/// MIME type of M3U playlists (excluded from music scanning).
pub const M3U_MIME_TYPE: &str = "audio/x-mpegurl";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn components() {
        let c = Components::parse_unix("/a//b/c/");
        assert_eq!(c.parts(), ["a", "b", "c"]);
        assert_eq!(c.name(), Some("c"));
        assert_eq!(c.parent().unix_string(), "a/b");
        assert_eq!(c.windows_string(), "a\\b\\c");
        assert_eq!(c.child("d").unix_string(), "a/b/c/d");
        assert_eq!(c.child(""), c);
        assert_eq!(c.depth(1).unix_string(), "b/c");
        assert!(Components::parse_unix("a/b").contains(&c));
        assert!(!c.contains(&Components::parse_unix("a/b")));
        assert_eq!(Components::parse_unix("a").containing(&c).unix_string(), "b/c");
        assert_eq!(Components::parse_windows("\\Music\\x.mp3").parts(), ["Music", "x.mp3"]);
        assert!(Components::root().contains(&c));
    }

    #[test]
    fn format_inference() {
        assert_eq!(Format::infer("audio/mpeg", "audio/mpeg"), Format::Mpeg3);
        assert_eq!(Format::infer("audio/mp4", "audio/aac"), Format::Mpeg4(Some(Box::new(Format::Aac))));
        assert_eq!(Format::infer("audio/ogg", "audio/opus"), Format::Ogg(Some(Box::new(Format::Opus))));
        assert_eq!(Format::infer("application/ogg", "audio/vorbis"), Format::Ogg(Some(Box::new(Format::Vorbis))));
        assert_eq!(Format::infer("audio/x-wav", "audio/wav"), Format::Wav);
        assert_eq!(Format::infer("audio/flac", "audio/whatever"), Format::Flac);
        assert_eq!(Format::infer("audio/mp4", "audio/mp4"), Format::Mpeg4(None));
        assert_eq!(Format::infer("audio/x-matroska", "audio/foo"), Format::Unknown("audio/x-matroska".into()));
        assert_eq!(Format::Unknown("audio/x-matroska".into()).unknown_extension().as_deref(), Some("MKA"));
    }
}
