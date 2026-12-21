//! The scan pipeline (`Musikr.kt`, `pipeline/**`): explore → classify/cache lookup →
//! extract → interpret → build the graph → [`Library`].
//!
//! Exploration runs on its own thread, files are processed by a pool of worker threads (cache
//! hydration, metadata extraction, cover creation, interpretation), and the calling thread
//! receives results, reports progress, writes the cache and finally builds the graph. Songs are
//! added to the graph in URI order so results do not depend on thread timing.

use std::collections::HashSet;
use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crossbeam_channel as channel;

use crate::cache::{Audio, CacheResult, CachedFile, MutableCache};
use crate::covers::{Cover, MutableCovers};
use crate::fs::{DeviceFile, ExploreSink, Explorer, FileOpener, M3U_MIME_TYPE};
use crate::graph::{GraphBuilder, PrePlaylist};
use crate::interpret::{Interpretation, PreSong, RawSong, interpret_song};
use crate::metadata::{MetadataResult, extract};
use crate::model::Library;
use crate::playlist::PlaylistStore;
use crate::tag::parse_tags;
use crate::util::now_ms;

/// Everything a scan needs (`Config` + `Storage` + `Interpretation`).
#[derive(Clone)]
pub struct Config {
    /// Finds files.
    pub explorer: Arc<dyn Explorer>,
    /// Opens files for metadata extraction.
    pub opener: Arc<dyn FileOpener>,
    /// The scan cache (wrap in [`crate::cache::WriteOnlyCache`] to rescan without it).
    pub cache: Arc<dyn MutableCache>,
    /// Cover sources (see [`crate::covers::settings`]).
    pub covers: Arc<dyn MutableCovers>,
    /// Stored playlists.
    pub playlists: Arc<dyn PlaylistStore>,
    /// Naming and separators.
    pub interpretation: Interpretation,
}

/// Scan progress (`IndexingProgress`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IndexingProgress {
    /// Files are being processed.
    Songs {
        /// Items fully processed.
        loaded: usize,
        /// Items found so far.
        explored: usize,
    },
    /// Building the library.
    Indeterminate,
}

/// Cooperative cancellation for [`run`].
#[derive(Clone, Default, Debug)]
pub struct CancelToken(Arc<AtomicBool>);

impl CancelToken {
    /// A fresh token.
    pub fn new() -> Self {
        Self::default()
    }
    /// Request cancellation.
    pub fn cancel(&self) {
        self.0.store(true, Ordering::SeqCst)
    }
    /// Whether cancellation was requested.
    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

/// Why a scan failed.
#[derive(Debug)]
pub enum ScanError {
    /// The scan was cancelled (cache writes made so far are persisted).
    Cancelled,
    /// Exploration or playlist storage failed.
    Io(io::Error),
}

impl std::fmt::Display for ScanError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ScanError::Cancelled => f.write_str("scan cancelled"),
            ScanError::Io(e) => write!(f, "scan failed: {e}"),
        }
    }
}

impl std::error::Error for ScanError {}

impl From<io::Error> for ScanError {
    fn from(e: io::Error) -> Self {
        ScanError::Io(e)
    }
}

/// The result of a scan (`LibraryResult`).
pub struct LibraryResult {
    /// The new library.
    pub library: Library,
    covers: Arc<dyn MutableCovers>,
}

impl LibraryResult {
    /// Delete stored covers no longer used by the library. Call after the library has been
    /// published to the rest of the app.
    pub fn cleanup(&self) -> io::Result<()> {
        let covers: Vec<Cover> = self.library.songs().iter().filter_map(|s| s.cover.clone()).collect();
        self.covers.cleanup(&covers)
    }
}

/// Number of worker threads (the original's `PARALLELISM`).
const PARALLELISM: usize = 8;

enum Outcome {
    NotAudio,
    Invalid,
    Song { raw: Box<RawSong>, pre: Box<PreSong>, write_cache: bool },
}

enum Event {
    Explored,
    Loaded(Outcome),
    ExploreFailed(io::Error),
}

struct Sink<'a> {
    tx: channel::Sender<DeviceFile>,
    cancel: &'a CancelToken,
}

impl ExploreSink for Sink<'_> {
    fn file(&self, file: DeviceFile) {
        let _ = self.tx.send(file);
    }
    fn is_cancelled(&self) -> bool {
        self.cancel.is_cancelled()
    }
}

fn is_audio_mime(mime: &str) -> bool {
    mime != M3U_MIME_TYPE
        && (mime.starts_with("audio/")
            || mime == "application/ogg"
            || mime == "application/x-ogg"
            || mime == "application/octet-stream")
}

fn process(file: DeviceFile, config: &Config, adding_ms: i64, events: &channel::Sender<Event>) {
    if !is_audio_mime(&file.mime_type) {
        let _ = events.send(Event::Explored);
        let _ = events.send(Event::Loaded(Outcome::NotAudio));
        return;
    }
    // Classify with the cache.
    let file = match config.cache.read(file) {
        CacheResult::Hit(cached) => {
            let _ = events.send(Event::Explored);
            let Some(audio) = cached.audio else {
                let _ = events.send(Event::Loaded(Outcome::NotAudio));
                return;
            };
            // Ok(cover) to use the cached entry; Err(()) if its stored cover has disappeared.
            let cover: Result<Option<Cover>, ()> = match &audio.cover_id {
                Some(id) => config.covers.obtain(id).map(Some).ok_or(()),
                None => Ok(None),
            };
            match cover {
                Ok(cover) => {
                    let raw = RawSong {
                        file: cached.file,
                        properties: audio.properties,
                        tags: audio.tags,
                        cover,
                        added_ms: cached.added_ms,
                    };
                    let pre = interpret_song(&raw, &config.interpretation);
                    let _ = events.send(Event::Loaded(Outcome::Song {
                        raw: Box::new(raw),
                        pre: Box::new(pre),
                        write_cache: false,
                    }));
                    return;
                }
                // The cover is gone: treat the file as new.
                Err(()) => cached.file,
            }
        }
        CacheResult::Stale { file, .. } | CacheResult::Miss(file) => {
            let _ = events.send(Event::Explored);
            file
        }
    };
    let outcome = extract_new(file, config, adding_ms);
    let _ = events.send(Event::Loaded(outcome));
}

fn extract_new(file: DeviceFile, config: &Config, adding_ms: i64) -> Outcome {
    let reader = match config.opener.open(&file.uri) {
        Ok(r) => r,
        Err(_) => return Outcome::Invalid,
    };
    let metadata = match extract(reader, file.path.name()) {
        MetadataResult::Success(m) => m,
        MetadataResult::NotAudio => return Outcome::NotAudio,
        MetadataResult::NoMetadata | MetadataResult::ProviderFailed(_) => return Outcome::Invalid,
    };
    let tags = parse_tags(&metadata);
    let cover = config.covers.create(&file, &metadata);
    let added_ms = file.added_ms.resolve().unwrap_or(adding_ms);
    let raw = RawSong { file, properties: metadata.properties, tags, cover, added_ms };
    let pre = interpret_song(&raw, &config.interpretation);
    Outcome::Song { raw: Box::new(raw), pre: Box::new(pre), write_cache: true }
}

/// Run a scan (`Musikr.run`). `on_progress` is called on the calling thread.
pub fn run(
    config: &Config,
    mut on_progress: impl FnMut(IndexingProgress),
    cancel: &CancelToken,
) -> Result<LibraryResult, ScanError> {
    on_progress(IndexingProgress::Songs { loaded: 0, explored: 0 });
    let adding_ms = now_ms();
    let (file_tx, file_rx) = channel::unbounded::<DeviceFile>();
    let (event_tx, event_rx) = channel::unbounded::<Event>();

    let mut songs: Vec<(RawSong, PreSong)> = Vec::new();
    let mut keep_uris: HashSet<String> = HashSet::new();
    let mut explored = 0usize;
    let mut loaded = 0usize;
    let mut explore_error = None;

    std::thread::scope(|scope| {
        {
            let explorer = config.explorer.clone();
            let event_tx = event_tx.clone();
            let sink = Sink { tx: file_tx, cancel };
            scope.spawn(move || {
                if let Err(e) = explorer.explore(&sink) {
                    let _ = event_tx.send(Event::ExploreFailed(e));
                }
                // Dropping the sink closes the file channel and lets the workers finish.
            });
        }
        for _ in 0..PARALLELISM {
            let file_rx = file_rx.clone();
            let event_tx = event_tx.clone();
            scope.spawn(move || {
                for file in file_rx {
                    if cancel.is_cancelled() {
                        continue;
                    }
                    process(file, config, adding_ms, &event_tx);
                }
            });
        }
        drop(event_tx);
        drop(file_rx);

        for event in event_rx {
            match event {
                Event::Explored => {
                    explored += 1;
                    on_progress(IndexingProgress::Songs { loaded, explored });
                }
                Event::Loaded(outcome) => {
                    loaded += 1;
                    on_progress(IndexingProgress::Songs { loaded, explored });
                    if let Outcome::Song { raw, pre, write_cache } = outcome {
                        if write_cache {
                            config.cache.write(&CachedFile {
                                file: raw.file.clone(),
                                audio: Some(Audio {
                                    properties: raw.properties.clone(),
                                    tags: raw.tags.clone(),
                                    cover_id: raw.cover.as_ref().map(|c| c.id().to_owned()),
                                }),
                                added_ms: raw.added_ms,
                            });
                        }
                        keep_uris.insert(raw.file.uri.clone());
                        songs.push((*raw, *pre));
                    }
                }
                Event::ExploreFailed(e) => {
                    explore_error.get_or_insert(e);
                    cancel_internal(cancel);
                }
            }
        }
    });

    if let Some(e) = explore_error {
        let _ = config.cache.flush();
        return Err(ScanError::Io(e));
    }
    if cancel.is_cancelled() {
        let _ = config.cache.flush();
        return Err(ScanError::Cancelled);
    }

    // Stored playlists are explored after the files, like the original.
    let stored = config.playlists.read()?;
    for _ in &stored {
        explored += 1;
        on_progress(IndexingProgress::Songs { loaded, explored });
    }
    for _ in &stored {
        loaded += 1;
        on_progress(IndexingProgress::Songs { loaded, explored });
    }
    on_progress(IndexingProgress::Indeterminate);

    config.cache.cleanup(&keep_uris)?;

    songs.sort_by(|a, b| a.0.file.uri.cmp(&b.0.file.uri));
    let mut builder = GraphBuilder::default();
    for (_, pre) in songs {
        builder.add_song(pre);
    }
    for p in stored {
        builder.add_playlist(PrePlaylist {
            uid: p.uid,
            name: config.interpretation.naming.known(&p.name, None),
            song_pointers: p.songs,
        });
    }
    let library = Library::from_graph(builder.build(), config.playlists.clone(), config.interpretation.naming);
    Ok(LibraryResult { library, covers: config.covers.clone() })
}

/// Exploration failures stop the workers through the same token as user cancellation; the
/// error is reported instead of `Cancelled`.
fn cancel_internal(cancel: &CancelToken) {
    cancel.cancel();
}
