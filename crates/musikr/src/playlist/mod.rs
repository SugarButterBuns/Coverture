//! User playlists: persistence (`playlist/db/**`), M3U import/export (`playlist/m3u/**`,
//! `ExternalPlaylistManager.kt`) and the migration from the old Room database (retried until it
//! has succeeded once).
//!
//! # Storage format
//!
//! [`FilePlaylistStore`] keeps all playlists in one file, `playlists.bin`: a 4-byte magic
//! (`MKRP`), a little-endian `u32` format version, then a `bincode` encoding of
//! `Vec<StoredPlaylist>` (UIDs are stored in their compact string form). Every mutation rewrites
//! the file atomically (temp file, fsync, rename), so a crash never loses committed playlists.
//! Unlike the cache, this file is user data: an unreadable file is an error, never silently
//! discarded.

pub mod external;
pub mod legacy;
pub mod m3u;

use std::io::{self, Write};
use std::path::{Path as FsPath, PathBuf};
use std::sync::Mutex;

use crate::uid::{Uid, UidItem};

/// A persisted playlist.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct StoredPlaylist {
    /// The playlist UID.
    pub uid: Uid,
    /// The name.
    pub name: String,
    /// Song UIDs in order (duplicates allowed).
    pub songs: Vec<Uid>,
}

/// Persistent playlist storage (`StoredPlaylists` + `PlaylistHandle`).
pub trait PlaylistStore: Send + Sync {
    /// All playlists, in storage order.
    fn read(&self) -> io::Result<Vec<StoredPlaylist>>;
    /// Create a playlist with a new random UID and return it.
    fn create(&self, name: &str, songs: &[Uid]) -> io::Result<Uid>;
    /// Rename a playlist.
    fn rename(&self, uid: &Uid, name: &str) -> io::Result<()>;
    /// Append songs.
    fn add(&self, uid: &Uid, songs: &[Uid]) -> io::Result<()>;
    /// Replace the songs.
    fn rewrite(&self, uid: &Uid, songs: &[Uid]) -> io::Result<()>;
    /// Delete a playlist.
    fn delete(&self, uid: &Uid) -> io::Result<()>;
}

/// Apply a mutation to an in-memory playlist list.
fn mutate(list: &mut [StoredPlaylist], uid: &Uid, f: impl FnOnce(&mut StoredPlaylist)) -> io::Result<()> {
    let p = list
        .iter_mut()
        .find(|p| p.uid == *uid)
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, format!("no playlist {uid}")))?;
    f(p);
    Ok(())
}

/// An in-memory store (tests, ephemeral sessions).
#[derive(Default)]
pub struct MemoryPlaylistStore {
    list: Mutex<Vec<StoredPlaylist>>,
}

impl MemoryPlaylistStore {
    /// A store with initial contents.
    pub fn with(list: Vec<StoredPlaylist>) -> Self {
        MemoryPlaylistStore { list: Mutex::new(list) }
    }
}

impl PlaylistStore for MemoryPlaylistStore {
    fn read(&self) -> io::Result<Vec<StoredPlaylist>> {
        Ok(self.list.lock().unwrap().clone())
    }
    fn create(&self, name: &str, songs: &[Uid]) -> io::Result<Uid> {
        let uid = Uid::random(UidItem::Playlist);
        self.list.lock().unwrap().push(StoredPlaylist { uid, name: name.into(), songs: songs.to_vec() });
        Ok(uid)
    }
    fn rename(&self, uid: &Uid, name: &str) -> io::Result<()> {
        mutate(&mut self.list.lock().unwrap(), uid, |p| p.name = name.into())
    }
    fn add(&self, uid: &Uid, songs: &[Uid]) -> io::Result<()> {
        mutate(&mut self.list.lock().unwrap(), uid, |p| p.songs.extend_from_slice(songs))
    }
    fn rewrite(&self, uid: &Uid, songs: &[Uid]) -> io::Result<()> {
        mutate(&mut self.list.lock().unwrap(), uid, |p| p.songs = songs.to_vec())
    }
    fn delete(&self, uid: &Uid) -> io::Result<()> {
        self.list.lock().unwrap().retain(|p| p.uid != *uid);
        Ok(())
    }
}

const MAGIC: &[u8; 4] = b"MKRP";
const VERSION: u32 = 1;

/// The playlist file name.
pub const PLAYLIST_FILE_NAME: &str = "playlists.bin";

/// The marker file (next to [`PLAYLIST_FILE_NAME`]) recording that the legacy Room playlists
/// were imported.
pub const LEGACY_IMPORTED_MARKER: &str = "playlists.legacy-imported";

/// The playlist store backed by `playlists.bin` (see the module documentation).
pub struct FilePlaylistStore {
    path: PathBuf,
    list: Mutex<Option<Vec<StoredPlaylist>>>,
}

impl FilePlaylistStore {
    /// A store at `dir/playlists.bin`.
    pub fn in_dir(dir: impl AsRef<FsPath>) -> Self {
        Self::at(dir.as_ref().join(PLAYLIST_FILE_NAME))
    }

    /// A store at exactly `path`.
    pub fn at(path: impl Into<PathBuf>) -> Self {
        FilePlaylistStore { path: path.into(), list: Mutex::new(None) }
    }

    /// Whether the store file exists yet.
    pub fn exists(&self) -> bool {
        self.path.exists()
    }

    /// Open the store in `dir`, importing the old Room database `legacy_db` (the app's
    /// `databases/user_music.db`) until that import has succeeded once. The legacy database is
    /// only read, never modified.
    ///
    /// The import is tracked by a marker file ([`LEGACY_IMPORTED_MARKER`]) written only after
    /// the imported playlists were saved, not by the existence of the store: if reading the
    /// legacy database fails, this returns the error, the caller may keep using a plain store
    /// (and save edits to it), and the next call retries the import. The import *merges*:
    /// legacy playlists whose UID is already in the store are skipped and everything else in the
    /// store is kept, so a retry (or a crash between saving and writing the marker) never
    /// duplicates or drops playlists.
    pub fn open_with_migration(dir: impl AsRef<FsPath>, legacy_db: Option<&FsPath>) -> io::Result<Self> {
        let dir = dir.as_ref();
        let store = Self::in_dir(dir);
        let marker = dir.join(LEGACY_IMPORTED_MARKER);
        match legacy_db {
            Some(db) if db.exists() && !marker.exists() => {
                let imported = legacy::read_room_playlists(db)?;
                store.merge(imported)?;
                std::fs::write(&marker, b"")?;
            }
            _ if !store.exists() => store.replace_all(Vec::new())?,
            _ => {}
        }
        Ok(store)
    }

    /// Add the playlists whose UIDs are not in the store yet (keeping their order, after the
    /// existing ones).
    pub fn merge(&self, playlists: Vec<StoredPlaylist>) -> io::Result<()> {
        self.update(|l| {
            for p in playlists {
                if !l.iter().any(|q| q.uid == p.uid) {
                    l.push(p);
                }
            }
            Ok(())
        })
    }

    fn load(&self) -> io::Result<Vec<StoredPlaylist>> {
        let bytes = match std::fs::read(&self.path) {
            Ok(b) => b,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e),
        };
        if bytes.len() < 8 || &bytes[..4] != MAGIC {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "not a playlist file"));
        }
        let version = u32::from_le_bytes(bytes[4..8].try_into().unwrap());
        if version != VERSION {
            return Err(io::Error::new(io::ErrorKind::InvalidData, format!("unknown playlist file version {version}")));
        }
        bincode::serde::decode_from_slice(&bytes[8..], bincode::config::standard())
            .map(|(v, _)| v)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
    }

    fn save(&self, list: &[StoredPlaylist]) -> io::Result<()> {
        let body =
            bincode::serde::encode_to_vec(list, bincode::config::standard()).map_err(io::Error::other)?;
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
        std::fs::rename(&tmp, &self.path)
    }

    fn update<R>(&self, f: impl FnOnce(&mut Vec<StoredPlaylist>) -> io::Result<R>) -> io::Result<R> {
        let mut guard = self.list.lock().unwrap_or_else(|e| e.into_inner());
        if guard.is_none() {
            *guard = Some(self.load()?);
        }
        let mut next = guard.as_ref().unwrap().clone();
        let r = f(&mut next)?;
        self.save(&next)?;
        *guard = Some(next);
        Ok(r)
    }

    /// Replace the whole contents (used by migration).
    pub fn replace_all(&self, list: Vec<StoredPlaylist>) -> io::Result<()> {
        self.update(|l| {
            *l = list;
            Ok(())
        })
    }
}

impl PlaylistStore for FilePlaylistStore {
    fn read(&self) -> io::Result<Vec<StoredPlaylist>> {
        let mut guard = self.list.lock().unwrap_or_else(|e| e.into_inner());
        if guard.is_none() {
            *guard = Some(self.load()?);
        }
        Ok(guard.as_ref().unwrap().clone())
    }
    fn create(&self, name: &str, songs: &[Uid]) -> io::Result<Uid> {
        let uid = Uid::random(UidItem::Playlist);
        self.update(|l| {
            l.push(StoredPlaylist { uid, name: name.into(), songs: songs.to_vec() });
            Ok(uid)
        })
    }
    fn rename(&self, uid: &Uid, name: &str) -> io::Result<()> {
        self.update(|l| mutate(l, uid, |p| p.name = name.into()))
    }
    fn add(&self, uid: &Uid, songs: &[Uid]) -> io::Result<()> {
        self.update(|l| mutate(l, uid, |p| p.songs.extend_from_slice(songs)))
    }
    fn rewrite(&self, uid: &Uid, songs: &[Uid]) -> io::Result<()> {
        self.update(|l| mutate(l, uid, |p| p.songs = songs.to_vec()))
    }
    fn delete(&self, uid: &Uid) -> io::Result<()> {
        self.update(|l| {
            l.retain(|p| p.uid != *uid);
            Ok(())
        })
    }
}
