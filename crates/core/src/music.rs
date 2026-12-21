//! The music repository (`MusicRepository`, `IndexingHolder`): runs scans on a worker thread,
//! publishes the library, tracks indexing state and performs playlist edits.

use std::io;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use musikr::cache::{FileCache, MutableCache, WriteOnlyCache};
use musikr::covers::settings::{covers_dir, mutable_covers};
use musikr::playlist::m3u::ExportConfig;
use musikr::playlist::{FilePlaylistStore, PlaylistStore};
use musikr::uid::Uuid;
use musikr::{
    CancelToken, Config, IndexingProgress, Interpretation, Library, MusicRef, Naming, Playlist, ScanError,
    Separators, SongId, Uid,
};

use crate::platform::Platform;
use crate::settings::AppSettings;
use crate::util::{EventBus, Subscription};

/// Why indexing failed (shown in the error details dialog).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IndexError {
    /// A short message.
    pub message: String,
    /// The detailed description (the original shows the stack trace).
    pub details: String,
}

impl IndexError {
    fn from_io(e: &io::Error) -> Self {
        IndexError { message: e.to_string(), details: format!("{e:?}") }
    }
}

/// The indexing state (`IndexingState`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IndexingState {
    /// Loading.
    Indexing(IndexingProgress),
    /// Finished, possibly with an error.
    Completed(Option<IndexError>),
}

/// What changed in a library publication (`MusicRepository.Changes`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MusicChanges {
    /// Songs, albums, artists or genres changed.
    pub device: bool,
    /// Playlists changed.
    pub user: bool,
}

/// Repository events.
#[derive(Clone, Debug)]
pub enum MusicEvent {
    /// A new library was published.
    LibraryChanged(MusicChanges),
    /// The indexing state changed.
    IndexingChanged(IndexingState),
}

struct State {
    library: Option<Library>,
    indexing: Option<IndexingState>,
    cancel: Option<CancelToken>,
    worker: Option<JoinHandle<()>>,
    generation: u64,
}

struct Inner {
    platform: Arc<dyn Platform>,
    settings: AppSettings,
    playlists: Arc<dyn PlaylistStore>,
    state: Mutex<State>,
    events: EventBus<MusicEvent>,
}

/// The repository. Cheap to clone.
#[derive(Clone)]
pub struct MusicRepository {
    inner: Arc<Inner>,
}

/// The result of resolving and importing a playlist file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportedSongs {
    /// The playlist's name (from `#PLAYLIST:` or the file name).
    pub name: Option<String>,
    /// The songs that exist in the library.
    pub songs: Vec<SongId>,
}

impl MusicRepository {
    /// Create the repository. Opens the playlist store in the files directory, importing the
    /// original Room database (`databases/user_music.db`) until that has succeeded once.
    pub fn new(platform: Arc<dyn Platform>, settings: AppSettings) -> io::Result<Self> {
        let files = platform.files_dir();
        std::fs::create_dir_all(&files)?;
        let legacy = platform.data_dir().join("databases").join("user_music.db");
        let store = match FilePlaylistStore::open_with_migration(&files, Some(&legacy)) {
            Ok(s) => s,
            Err(e) => {
                // The import is only marked done once it succeeds, so it is retried (and merged
                // with any playlists saved meanwhile) on the next launch.
                log::error!("unable to import legacy playlists, will retry next launch: {e}");
                FilePlaylistStore::in_dir(&files)
            }
        };
        Ok(MusicRepository {
            inner: Arc::new(Inner {
                platform,
                settings,
                playlists: Arc::new(store),
                state: Mutex::new(State {
                    library: None,
                    indexing: None,
                    cancel: None,
                    worker: None,
                    generation: 0,
                }),
                events: EventBus::new(),
            }),
        })
    }

    /// The current library, if loaded.
    pub fn library(&self) -> Option<Library> {
        self.inner.state.lock().unwrap().library.clone()
    }

    /// The indexing state (`None` before the first index request).
    pub fn indexing_state(&self) -> Option<IndexingState> {
        self.inner.state.lock().unwrap().indexing.clone()
    }

    /// Subscribe to repository events.
    #[must_use]
    pub fn subscribe(&self, f: impl Fn(&MusicEvent) + Send + Sync + 'static) -> Subscription {
        self.inner.events.subscribe(f)
    }

    /// `find(uid)`.
    pub fn find(&self, uid: &Uid) -> Option<MusicRef> {
        self.library()?.find(uid)
    }

    /// Start indexing if nothing has been requested yet (`IndexingHolder.start`).
    pub fn start(&self) {
        if self.indexing_state().is_none() {
            self.request_index(true);
        }
    }

    /// Cancel any running scan and start a new one (`requestIndex`). `with_cache = false` is a
    /// full rescan.
    pub fn request_index(&self, with_cache: bool) {
        let (cancel, generation, old) = {
            let mut s = self.inner.state.lock().unwrap();
            if let Some(c) = s.cancel.take() {
                c.cancel();
            }
            s.generation += 1;
            let cancel = CancelToken::new();
            s.cancel = Some(cancel.clone());
            (cancel, s.generation, s.worker.take())
        };
        let this = self.clone();
        let handle = std::thread::Builder::new()
            .name("coverture-indexer".into())
            .spawn(move || {
                // Let a cancelled scan wind down first so they do not race on the cache.
                if let Some(old) = old {
                    let _ = old.join();
                }
                this.index(with_cache, &cancel, generation);
            })
            .expect("spawn indexer thread");
        self.inner.state.lock().unwrap().worker = Some(handle);
    }

    /// Wait for the current scan (tests).
    pub fn wait_for_index(&self) {
        let worker = self.inner.state.lock().unwrap().worker.take();
        if let Some(w) = worker {
            let _ = w.join();
        }
    }

    /// Cancel the current scan.
    pub fn cancel_index(&self) {
        if let Some(c) = self.inner.state.lock().unwrap().cancel.take() {
            c.cancel();
        }
    }

    fn is_current(&self, generation: u64) -> bool {
        self.inner.state.lock().unwrap().generation == generation
    }

    fn set_indexing(&self, generation: u64, state: IndexingState) {
        {
            let mut s = self.inner.state.lock().unwrap();
            if s.generation != generation {
                return;
            }
            s.indexing = Some(state.clone());
        }
        self.inner.events.emit(&MusicEvent::IndexingChanged(state));
    }

    fn index(&self, with_cache: bool, cancel: &CancelToken, generation: u64) {
        self.set_indexing(generation, IndexingState::Indexing(IndexingProgress::Indeterminate));
        match self.index_impl(with_cache, cancel, generation) {
            Ok(()) => {}
            Err(ScanError::Cancelled) => log::debug!("indexing cancelled"),
            Err(ScanError::Io(e)) => {
                log::error!("music indexing failed: {e:?}");
                self.set_indexing(generation, IndexingState::Completed(Some(IndexError::from_io(&e))));
            }
        }
    }

    fn index_impl(&self, with_cache: bool, cancel: &CancelToken, generation: u64) -> Result<(), ScanError> {
        let settings = &self.inner.settings;
        let platform = &self.inner.platform;
        let separators = Separators::from(&settings.separators());
        let naming = if settings.intelligent_sorting() { Naming::Intelligent } else { Naming::Simple };
        let current = settings.revision();
        let new_revision = current.filter(|_| with_cache).unwrap_or_else(Uuid::random);
        let files = platform.files_dir();
        let file_cache = FileCache::in_dir(&files);
        let cache: Arc<dyn MutableCache> =
            if with_cache { Arc::new(file_cache) } else { Arc::new(WriteOnlyCache(file_cache)) };
        let opener = platform.file_opener();
        let covers =
            mutable_covers(settings.cover_mode(), new_revision, &covers_dir(&files), opener.clone()).map_err(ScanError::Io)?;
        let explorer = platform.explorer(&settings.location_query()).map_err(ScanError::Io)?;
        let config = Config {
            explorer,
            opener,
            cache,
            covers,
            playlists: self.inner.playlists.clone(),
            interpretation: Interpretation { naming, separators },
        };
        let result = musikr::run(
            &config,
            |p| self.set_indexing(generation, IndexingState::Indexing(p)),
            cancel,
        )?;
        if !self.is_current(generation) {
            return Err(ScanError::Cancelled);
        }
        settings.set_revision(new_revision);
        self.emit_library(result.library.clone());
        if let Err(e) = result.cleanup() {
            log::warn!("cover cleanup failed: {e}");
        }
        self.set_indexing(generation, IndexingState::Completed(None));
        Ok(())
    }

    fn emit_library(&self, new: Library) {
        let changes = {
            let mut s = self.inner.state.lock().unwrap();
            let changes = match &s.library {
                Some(old) => MusicChanges { device: old.device_music_changed(&new), user: old.playlists_changed(&new) },
                None => MusicChanges { device: true, user: true },
            };
            if !changes.device && !changes.user {
                log::debug!("library has not changed, skipping update");
                return;
            }
            s.library = Some(new);
            changes
        };
        self.inner.events.emit(&MusicEvent::LibraryChanged(changes));
    }

    fn user_edit(&self, f: impl FnOnce(&Library) -> io::Result<Library>) -> io::Result<()> {
        let library = self.library().ok_or_else(|| io::Error::other("no library"))?;
        let new = f(&library)?;
        self.inner.state.lock().unwrap().library = Some(new);
        self.inner.events.emit(&MusicEvent::LibraryChanged(MusicChanges { device: false, user: true }));
        Ok(())
    }

    /// Create a playlist; returns its UID.
    pub fn create_playlist(&self, name: &str, songs: &[SongId]) -> io::Result<Uid> {
        let mut uid = None;
        self.user_edit(|lib| {
            let (new, u) = lib.create_playlist(name, songs)?;
            uid = Some(u);
            Ok(new)
        })?;
        Ok(uid.unwrap())
    }

    /// Rename a playlist.
    pub fn rename_playlist(&self, playlist: &Uid, name: &str) -> io::Result<()> {
        self.user_edit(|lib| lib.rename_playlist(playlist, name))
    }

    /// Delete a playlist.
    pub fn delete_playlist(&self, playlist: &Uid) -> io::Result<()> {
        self.user_edit(|lib| lib.delete_playlist(playlist))
    }

    /// Append songs to a playlist.
    pub fn add_to_playlist(&self, songs: &[SongId], playlist: &Uid) -> io::Result<()> {
        self.user_edit(|lib| lib.add_to_playlist(playlist, songs))
    }

    /// Replace a playlist's songs.
    pub fn rewrite_playlist(&self, playlist: &Uid, songs: &[SongId]) -> io::Result<()> {
        self.user_edit(|lib| lib.rewrite_playlist(playlist, songs))
    }

    /// Read an M3U file chosen by the user and resolve it against the library
    /// (`ExternalPlaylistManager.import`). `None` if it cannot be read or has no entries.
    pub fn import_playlist(&self, uri: &str) -> Option<ImportedSongs> {
        let library = self.library()?;
        let platform = &self.inner.platform;
        let path = platform.document_path(uri)?;
        let volumes = platform.volumes().volumes();
        let imported = match musikr::playlist::external::import(&*platform.file_opener(), uri, &path, &volumes) {
            Ok(Some(i)) => i,
            Ok(None) => return None,
            Err(e) => {
                log::error!("unable to import playlist {uri}: {e}");
                return None;
            }
        };
        Some(ImportedSongs { name: imported.name.clone(), songs: imported.resolve(&library) })
    }

    /// Write a playlist to an M3U file chosen by the user. Returns whether it succeeded.
    pub fn export_playlist(&self, playlist: &Playlist, uri: &str, config: ExportConfig) -> bool {
        let Some(library) = self.library() else { return false };
        let platform = &self.inner.platform;
        let Some(path) = platform.document_path(uri) else { return false };
        match musikr::playlist::external::export(&*platform.file_opener(), &library, playlist, uri, &path, config) {
            Ok(()) => true,
            Err(e) => {
                log::error!("unable to export playlist to {uri}: {e}");
                false
            }
        }
    }
}
