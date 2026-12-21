//! The scan cache (`cache/**`), replacing the Room `music_cache.db`.
//!
//! # Storage choice
//!
//! The cache is a single file, `music_cache.bin`: an 8-byte magic/version header followed by a
//! `bincode` (pure Rust, serde) encoding of every cached entry, keyed by file URI. It is loaded
//! lazily into a `HashMap` on the first lookup, updated in memory during the scan, and written
//! back atomically (temp file + rename) when the scan finishes or is cancelled. This fits the
//! access pattern exactly (one bulk read, one bulk write per scan, lookups by URI), keeps 50k
//! entries in a few MB, needs no SQL engine (and therefore no C), and a corrupt or
//! version-mismatched file is simply treated as empty: the cache is always rebuildable. The old
//! Room cache is not migrated for that reason.

use std::collections::{HashMap, HashSet};
use std::io::{self, Write};
use std::path::PathBuf;
use std::sync::Mutex;

use crate::fs::DeviceFile;
use crate::metadata::Properties;
use crate::tag::ParsedTags;

/// Cached audio data of a file.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Audio {
    /// Audio properties.
    pub properties: Properties,
    /// Parsed tags.
    pub tags: ParsedTags,
    /// The cover ID, if the file had a cover.
    pub cover_id: Option<String>,
}

/// A cached file (`CachedFile`).
#[derive(Clone, Debug)]
pub struct CachedFile {
    /// The file (always the freshly explored instance).
    pub file: DeviceFile,
    /// The cached audio data.
    pub audio: Option<Audio>,
    /// When the file was first added.
    pub added_ms: i64,
}

/// The result of a cache lookup.
#[derive(Debug)]
#[expect(
    clippy::large_enum_variant,
    reason = "consumed right after each lookup, never stored in bulk; boxing would add an allocation per song"
)]
pub enum CacheResult {
    /// Valid cached data.
    Hit(CachedFile),
    /// Nothing cached.
    Miss(DeviceFile),
    /// Cached data exists but the file was modified since.
    Stale {
        /// The file.
        file: DeviceFile,
        /// The previously recorded added time.
        added_ms: i64,
    },
}

/// Read access to the cache.
pub trait Cache: Send + Sync {
    /// Look up a file.
    fn read(&self, file: DeviceFile) -> CacheResult;
}

/// Read/write access to the cache.
pub trait MutableCache: Cache {
    /// Record a file.
    fn write(&self, cached: &CachedFile);
    /// Drop every entry whose URI is not in `keep_uris`, then persist.
    fn cleanup(&self, keep_uris: &HashSet<String>) -> io::Result<()>;
    /// Persist pending writes without dropping anything (used when a scan is cancelled).
    fn flush(&self) -> io::Result<()>;
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
struct Entry {
    modified_ms: i64,
    added_ms: i64,
    audio: Option<Audio>,
}

const MAGIC: &[u8; 4] = b"MKRC";
const VERSION: u32 = 1;

/// The cache file name inside the cache directory.
pub const CACHE_FILE_NAME: &str = "music_cache.bin";

/// A file-backed cache (see the module documentation).
pub struct FileCache {
    path: PathBuf,
    state: Mutex<Option<CacheState>>,
}

struct CacheState {
    entries: HashMap<String, Entry>,
    dirty: bool,
}

impl FileCache {
    /// A cache stored at `dir/music_cache.bin`.
    pub fn in_dir(dir: impl Into<PathBuf>) -> Self {
        FileCache { path: dir.into().join(CACHE_FILE_NAME), state: Mutex::new(None) }
    }

    /// A cache stored at exactly `path`.
    pub fn at(path: impl Into<PathBuf>) -> Self {
        FileCache { path: path.into(), state: Mutex::new(None) }
    }

    fn load(&self) -> HashMap<String, Entry> {
        let Ok(bytes) = std::fs::read(&self.path) else { return HashMap::new() };
        if bytes.len() < 8 || &bytes[..4] != MAGIC || bytes[4..8] != VERSION.to_le_bytes() {
            return HashMap::new();
        }
        bincode::serde::decode_from_slice(&bytes[8..], bincode::config::standard())
            .map(|(m, _)| m)
            .unwrap_or_default()
    }

    fn with_state<R>(&self, f: impl FnOnce(&mut CacheState) -> R) -> R {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let state = guard.get_or_insert_with(|| CacheState { entries: self.load(), dirty: false });
        f(state)
    }

    fn persist(&self, state: &mut CacheState) -> io::Result<()> {
        if !state.dirty {
            return Ok(());
        }
        let body = bincode::serde::encode_to_vec(&state.entries, bincode::config::standard())
            .map_err(io::Error::other)?;
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let tmp = self.path.with_extension("bin.tmp");
        {
            let mut f = io::BufWriter::new(std::fs::File::create(&tmp)?);
            f.write_all(MAGIC)?;
            f.write_all(&VERSION.to_le_bytes())?;
            f.write_all(&body)?;
            f.into_inner().map_err(|e| e.into_error())?.sync_all()?;
        }
        std::fs::rename(&tmp, &self.path)?;
        state.dirty = false;
        Ok(())
    }

    /// Number of entries (loads the file if needed).
    pub fn len(&self) -> usize {
        self.with_state(|s| s.entries.len())
    }

    /// Whether the cache is empty.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl Cache for FileCache {
    fn read(&self, file: DeviceFile) -> CacheResult {
        self.with_state(|s| match s.entries.get(&file.uri) {
            None => CacheResult::Miss(file),
            Some(e) if e.modified_ms != file.modified_ms => {
                CacheResult::Stale { added_ms: e.added_ms, file }
            }
            Some(e) => CacheResult::Hit(CachedFile { audio: e.audio.clone(), added_ms: e.added_ms, file }),
        })
    }
}

impl MutableCache for FileCache {
    fn write(&self, cached: &CachedFile) {
        let entry = Entry {
            modified_ms: cached.file.modified_ms,
            added_ms: cached.added_ms,
            audio: cached.audio.clone(),
        };
        self.with_state(|s| {
            if s.entries.get(&cached.file.uri) != Some(&entry) {
                s.entries.insert(cached.file.uri.clone(), entry);
                s.dirty = true;
            }
        });
    }

    fn cleanup(&self, keep_uris: &HashSet<String>) -> io::Result<()> {
        self.with_state(|s| {
            let before = s.entries.len();
            s.entries.retain(|k, _| keep_uris.contains(k));
            if s.entries.len() != before {
                s.dirty = true;
            }
            self.persist(s)
        })
    }

    fn flush(&self) -> io::Result<()> {
        self.with_state(|s| self.persist(s))
    }
}

/// Ignores cached data while still recording new data (the app's `WriteOnlyMutableCache`, used
/// for "rescan" without cache): hits are reported as stale.
pub struct WriteOnlyCache<C: MutableCache>(pub C);

impl<C: MutableCache> Cache for WriteOnlyCache<C> {
    fn read(&self, file: DeviceFile) -> CacheResult {
        match self.0.read(file) {
            CacheResult::Hit(c) => CacheResult::Stale { added_ms: c.added_ms, file: c.file },
            other => other,
        }
    }
}

impl<C: MutableCache> MutableCache for WriteOnlyCache<C> {
    fn write(&self, cached: &CachedFile) {
        self.0.write(cached)
    }
    fn cleanup(&self, keep_uris: &HashSet<String>) -> io::Result<()> {
        self.0.cleanup(keep_uris)
    }
    fn flush(&self) -> io::Result<()> {
        self.0.flush()
    }
}

impl<C: MutableCache + ?Sized> Cache for std::sync::Arc<C> {
    fn read(&self, file: DeviceFile) -> CacheResult {
        (**self).read(file)
    }
}

impl<C: MutableCache + ?Sized> MutableCache for std::sync::Arc<C> {
    fn write(&self, cached: &CachedFile) {
        (**self).write(cached)
    }
    fn cleanup(&self, keep_uris: &HashSet<String>) -> io::Result<()> {
        (**self).cleanup(keep_uris)
    }
    fn flush(&self) -> io::Result<()> {
        (**self).flush()
    }
}

/// A cache that stores nothing.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoCache;

impl Cache for NoCache {
    fn read(&self, file: DeviceFile) -> CacheResult {
        CacheResult::Miss(file)
    }
}

impl MutableCache for NoCache {
    fn write(&self, _cached: &CachedFile) {}
    fn cleanup(&self, _keep_uris: &HashSet<String>) -> io::Result<()> {
        Ok(())
    }
    fn flush(&self) -> io::Result<()> {
        Ok(())
    }
}
