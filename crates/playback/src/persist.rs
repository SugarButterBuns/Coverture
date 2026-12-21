//! Playback state persistence (port of `PersistenceRepository`), stored as a small versioned text
//! file in the app's data directory instead of the original Room database.
//!
//! What is saved is exactly what the original saved: the current index (in play order), the
//! position, the repeat mode, the current song's UID, the parent's UID, the queue heap (UIDs in
//! insertion order) and the shuffled mapping (heap indices in play order; empty if unshuffled).
//! On restore, UIDs are resolved back into tracks; missing songs are dropped and the mapping and
//! index are corrected (see
//! [`PlaybackStateManager::apply_saved_state`](crate::PlaybackStateManager::apply_saved_state)).

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::settings::RepeatMode;
use crate::track::{Parent, Track};

/// The file name used inside the data directory.
pub const STATE_FILE_NAME: &str = "playback_state.v1";
const MAGIC: &str = "COVERTURE-PLAYBACK-STATE 1";

/// A condensed, persistable playback state with resolved tracks (port of
/// `PlaybackStateManager.SavedState`).
pub struct SavedState<T> {
    /// Position in the current song, in ms.
    pub position_ms: u64,
    /// The repeat mode.
    pub repeat_mode: RepeatMode,
    /// What was being played from (if it still exists).
    pub parent: Option<Parent>,
    /// The queue heap; `None` for songs that no longer exist.
    pub heap: Vec<Option<Arc<T>>>,
    /// The shuffled mapping (heap indices in play order), empty if unshuffled.
    pub shuffled_mapping: Vec<usize>,
    /// The current index in play order.
    pub index: i64,
    /// The UID of the current song.
    pub song_uid: String,
}

impl<T> Clone for SavedState<T> {
    fn clone(&self) -> Self {
        Self {
            position_ms: self.position_ms,
            repeat_mode: self.repeat_mode,
            parent: self.parent.clone(),
            heap: self.heap.clone(),
            shuffled_mapping: self.shuffled_mapping.clone(),
            index: self.index,
            song_uid: self.song_uid.clone(),
        }
    }
}

/// The on-disk form of a [`SavedState`] (UIDs only). Also useful for importing the original
/// app's Room database (`playback_persistence.db`: tables `PlaybackState`, `QueueHeapItem`,
/// `QueueShuffledMappingItem`) from the app layer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RawSavedState {
    /// Current index in play order.
    pub index: i64,
    /// Position in ms.
    pub position_ms: u64,
    /// Repeat mode.
    pub repeat_mode: RepeatMode,
    /// UID of the current song.
    pub song_uid: String,
    /// UID of the parent, if any.
    pub parent_uid: Option<String>,
    /// Heap UIDs, in insertion order.
    pub heap: Vec<String>,
    /// Shuffled mapping.
    pub shuffled_mapping: Vec<usize>,
}

impl<T: Track> SavedState<T> {
    /// Convert into the raw form. Returns `None` if the heap contains unresolved songs (the
    /// original required every heap song to be present when saving).
    pub fn to_raw(&self) -> Option<RawSavedState> {
        Some(RawSavedState {
            index: self.index,
            position_ms: self.position_ms,
            repeat_mode: self.repeat_mode,
            song_uid: self.song_uid.clone(),
            parent_uid: self.parent.as_ref().map(|p| p.uid.clone()),
            heap: self
                .heap
                .iter()
                .map(|s| s.as_ref().map(|s| s.uid().to_string()))
                .collect::<Option<Vec<_>>>()?,
            shuffled_mapping: self.shuffled_mapping.clone(),
        })
    }
}

impl RawSavedState {
    /// Resolve UIDs into tracks/parents. Songs that cannot be resolved become `None` in the heap;
    /// a parent that cannot be resolved is dropped.
    pub fn resolve<T: Track>(
        &self,
        resolve_track: &dyn Fn(&str) -> Option<Arc<T>>,
        resolve_parent: &dyn Fn(&str) -> Option<Parent>,
    ) -> SavedState<T> {
        SavedState {
            position_ms: self.position_ms,
            repeat_mode: self.repeat_mode,
            parent: self.parent_uid.as_deref().and_then(resolve_parent),
            heap: self.heap.iter().map(|u| resolve_track(u)).collect(),
            shuffled_mapping: self.shuffled_mapping.clone(),
            index: self.index,
            song_uid: self.song_uid.clone(),
        }
    }

    /// Serialize to the text format.
    pub fn to_text(&self) -> String {
        let mut s = String::new();
        s.push_str(MAGIC);
        s.push('\n');
        s.push_str(&format!("index={}\n", self.index));
        s.push_str(&format!("position_ms={}\n", self.position_ms));
        s.push_str(&format!("repeat_mode={}\n", self.repeat_mode.name()));
        s.push_str(&format!("song_uid={}\n", escape(&self.song_uid)));
        if let Some(p) = &self.parent_uid {
            s.push_str(&format!("parent_uid={}\n", escape(p)));
        }
        s.push_str(&format!("heap={}\n", self.heap.len()));
        for uid in &self.heap {
            s.push_str(&escape(uid));
            s.push('\n');
        }
        s.push_str(&format!("mapping={}\n", self.shuffled_mapping.len()));
        for i in &self.shuffled_mapping {
            s.push_str(&format!("{i}\n"));
        }
        s
    }

    /// Parse the text format. Returns `None` if malformed.
    pub fn from_text(text: &str) -> Option<Self> {
        let mut lines = text.lines();
        if lines.next()? != MAGIC {
            return None;
        }
        let mut field = |name: &str| -> Option<String> {
            let line = lines.next()?;
            line.strip_prefix(name)?.strip_prefix('=').map(str::to_string)
        };
        let index = field("index")?.parse().ok()?;
        let position_ms = field("position_ms")?.parse().ok()?;
        let repeat_mode = RepeatMode::from_name(&field("repeat_mode")?)?;
        let song_uid = unescape(&field("song_uid")?)?;
        let mut rest: Vec<&str> = lines.collect();
        let mut parent_uid = None;
        if let Some(p) = rest.first().and_then(|l| l.strip_prefix("parent_uid=")) {
            parent_uid = Some(unescape(p)?);
            rest.remove(0);
        }
        let mut it = rest.into_iter();
        let heap_len: usize = it.next()?.strip_prefix("heap=")?.parse().ok()?;
        let mut heap = Vec::with_capacity(heap_len.min(1 << 20));
        for _ in 0..heap_len {
            heap.push(unescape(it.next()?)?);
        }
        let mapping_len: usize = it.next()?.strip_prefix("mapping=")?.parse().ok()?;
        let mut shuffled_mapping = Vec::with_capacity(mapping_len.min(1 << 20));
        for _ in 0..mapping_len {
            shuffled_mapping.push(it.next()?.parse().ok()?);
        }
        Some(Self { index, position_ms, repeat_mode, song_uid, parent_uid, heap, shuffled_mapping })
    }
}

fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            c => out.push(c),
        }
    }
    out
}

fn unescape(s: &str) -> Option<String> {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next()? {
                '\\' => out.push('\\'),
                'n' => out.push('\n'),
                'r' => out.push('\r'),
                _ => return None,
            }
        } else {
            out.push(c);
        }
    }
    Some(out)
}

/// Reads and writes the persisted playback state in a directory.
#[derive(Clone, Debug)]
pub struct PersistenceRepository {
    path: PathBuf,
}

impl PersistenceRepository {
    /// A repository storing its file in `data_dir` (created if needed when saving).
    pub fn new(data_dir: impl AsRef<Path>) -> Self {
        Self { path: data_dir.as_ref().join(STATE_FILE_NAME) }
    }

    /// The path of the state file.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Read the raw state. `Ok(None)` if nothing is saved.
    pub fn read_raw(&self) -> io::Result<Option<RawSavedState>> {
        match fs::read_to_string(&self.path) {
            Ok(text) => RawSavedState::from_text(&text)
                .map(Some)
                .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "malformed playback state")),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Write (or with `None`, clear) the raw state atomically (write + rename).
    pub fn write_raw(&self, state: Option<&RawSavedState>) -> io::Result<()> {
        match state {
            None => match fs::remove_file(&self.path) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
                _ => Ok(()),
            },
            Some(state) => {
                if let Some(dir) = self.path.parent() {
                    fs::create_dir_all(dir)?;
                }
                let tmp = self.path.with_extension("tmp");
                {
                    let mut f = fs::File::create(&tmp)?;
                    f.write_all(state.to_text().as_bytes())?;
                    f.sync_all()?;
                }
                fs::rename(&tmp, &self.path)
            }
        }
    }

    /// Read and resolve the saved state (`readState`). Returns `None` if nothing is saved or the
    /// file cannot be read (errors are logged, as in the original).
    pub fn read_state<T: Track>(
        &self,
        resolve_track: &dyn Fn(&str) -> Option<Arc<T>>,
        resolve_parent: &dyn Fn(&str) -> Option<Parent>,
    ) -> Option<SavedState<T>> {
        match self.read_raw() {
            Ok(Some(raw)) => Some(raw.resolve(resolve_track, resolve_parent)),
            Ok(None) => None,
            Err(e) => {
                log::error!("unable to read playback state: {e}");
                None
            }
        }
    }

    /// Persist a state, or clear it with `None` (`saveState`). Returns whether it succeeded.
    pub fn save_state<T: Track>(&self, state: Option<&SavedState<T>>) -> bool {
        let raw = match state {
            Some(s) => match s.to_raw() {
                Some(r) => Some(r),
                None => {
                    log::error!("cannot save a playback state with unresolved songs");
                    return false;
                }
            },
            None => None,
        };
        match self.write_raw(raw.as_ref()) {
            Ok(()) => true,
            Err(e) => {
                log::error!("unable to write playback state: {e}");
                false
            }
        }
    }
}
