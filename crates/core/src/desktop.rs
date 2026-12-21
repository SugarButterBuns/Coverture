//! A `std::fs` [`Platform`] for the desktop build and tests.
//!
//! Location URIs are absolute folder paths. Audio goes to a [`NullSink`] unless a custom sink
//! factory is given (or, with the `desktop-audio` feature on Windows, the WASAPI sink).
//! Platform UI requests (pickers, permission prompts) are routed to an optional handler so the
//! desktop front end can show its own dialogs; without one they are cancelled.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use musikr::fs::std_fs::{StdFileOpener, StdFsExplorer, local_path, local_volumes};
use musikr::fs::{Explorer, FileOpener, VolumeManager};
use playback::{AudioSink, MediaSource, NullSink};

use crate::platform::{
    IndexerNotification, LocationInfo, MediaOpener, Platform, PlatformRequest, PlatformResponse, Responder,
};
use crate::settings::LocationQuery;
use crate::text::Text;

type SinkFactory = Box<dyn Fn() -> Box<dyn AudioSink> + Send + Sync>;
type RequestHandler = Arc<dyn Fn(PlatformRequest, Responder) + Send + Sync>;

/// Records what the app asked the platform to show (useful for tests and the desktop shell).
#[derive(Debug, Default, Clone)]
pub struct DesktopLog {
    /// Toasts shown.
    pub toasts: Vec<Text>,
    /// URLs opened.
    pub urls: Vec<String>,
    /// Last indexer notification.
    pub indexer_notification: Option<IndexerNotification>,
    /// Whether the playback service is in the foreground.
    pub playback_foreground: bool,
    /// Clipboard contents.
    pub clipboard: Option<String>,
    /// Shared items.
    pub shared: Vec<(String, String)>,
}

/// The desktop platform.
pub struct DesktopPlatform {
    data_dir: PathBuf,
    sink_factory: SinkFactory,
    request_handler: Mutex<Option<RequestHandler>>,
    log: Mutex<DesktopLog>,
    locale: String,
}

impl DesktopPlatform {
    /// A platform keeping its data under `data_dir` (`files/`, `cache/` are created inside).
    pub fn new(data_dir: impl Into<PathBuf>) -> Self {
        DesktopPlatform {
            data_dir: data_dir.into(),
            sink_factory: Box::new(default_sink),
            request_handler: Mutex::new(None),
            log: Mutex::new(DesktopLog::default()),
            locale: "en".to_owned(),
        }
    }

    /// Use a custom sink factory (e.g. `CaptureSink` in tests).
    pub fn with_sink(mut self, f: impl Fn() -> Box<dyn AudioSink> + Send + Sync + 'static) -> Self {
        self.sink_factory = Box::new(f);
        self
    }

    /// Handle platform UI requests (pickers, permission prompts).
    pub fn set_request_handler(&self, f: impl Fn(PlatformRequest, Responder) + Send + Sync + 'static) {
        *self.request_handler.lock().unwrap() = Some(Arc::new(f));
    }

    /// What has been shown so far.
    pub fn log(&self) -> DesktopLog {
        self.log.lock().unwrap().clone()
    }

    /// The default music folder (`~/Music`), if it exists.
    pub fn default_music_dir() -> Option<PathBuf> {
        let home = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME"))?;
        let dir = Path::new(&home).join("Music");
        dir.is_dir().then_some(dir)
    }
}

fn default_sink() -> Box<dyn AudioSink> {
    #[cfg(all(feature = "desktop-audio", windows))]
    {
        match playback::DesktopSink::new() {
            Ok(s) => return Box::new(s),
            Err(e) => log::error!("desktop audio output unavailable: {e:?}"),
        }
    }
    Box::new(NullSink::realtime(1.0, Duration::from_millis(100)))
}

struct FileMediaOpener;

impl MediaOpener for FileMediaOpener {
    fn open_media(&self, uri: &str) -> io::Result<Box<dyn MediaSource>> {
        Ok(Box::new(std::fs::File::open(uri)?))
    }
}

/// Explores the filtered folders (MediaStore include mode) or the default music folder.
fn media_store_roots(q: &crate::settings::MediaStoreLocations) -> (Vec<PathBuf>, Vec<PathBuf>) {
    use musikr::fs::mediastore::FilterMode;
    let filtered: Vec<PathBuf> = q.filtered.iter().map(PathBuf::from).collect();
    match q.mode {
        FilterMode::Include => (filtered, Vec::new()),
        FilterMode::Exclude => (DesktopPlatform::default_music_dir().into_iter().collect(), filtered),
    }
}

impl Platform for DesktopPlatform {
    fn package_name(&self) -> String {
        "io.github.sugarbutterbuns.coverture".to_owned()
    }
    fn data_dir(&self) -> PathBuf {
        self.data_dir.clone()
    }
    fn files_dir(&self) -> PathBuf {
        self.data_dir.join("files")
    }
    fn cache_dir(&self) -> PathBuf {
        self.data_dir.join("cache")
    }
    fn locale(&self) -> String {
        self.locale.clone()
    }
    fn file_opener(&self) -> Arc<dyn FileOpener> {
        Arc::new(StdFileOpener)
    }
    fn volumes(&self) -> Arc<dyn VolumeManager> {
        Arc::new(local_volumes())
    }
    fn explorer(&self, query: &LocationQuery) -> io::Result<Arc<dyn Explorer>> {
        let (roots, exclude, with_hidden) = match query {
            LocationQuery::Saf(q) => (
                q.sources.iter().map(PathBuf::from).filter(|p| p.is_dir()).collect::<Vec<_>>(),
                q.exclude.iter().map(PathBuf::from).collect::<Vec<_>>(),
                q.with_hidden,
            ),
            LocationQuery::MediaStore(q) => {
                let (r, e) = media_store_roots(q);
                (r, e, false)
            }
        };
        Ok(Arc::new(StdFsExplorer::explore(&roots, &exclude, with_hidden)))
    }
    fn location_info(&self, uri: &str) -> Option<LocationInfo> {
        let p = Path::new(uri);
        if !p.is_absolute() {
            return None;
        }
        Some(LocationInfo { uri: uri.to_owned(), display: local_path(p).resolve(), third_party: false })
    }
    fn open_location(&self, uri: &str) -> bool {
        Path::new(uri).is_dir()
    }
    fn document_path(&self, uri: &str) -> Option<musikr::fs::Path> {
        let p = Path::new(uri);
        p.is_absolute().then(|| local_path(p))
    }
    fn query_openable(&self, uri: &str) -> Option<(String, i64)> {
        let p = Path::new(uri);
        let meta = std::fs::metadata(p).ok()?;
        Some((p.file_name()?.to_string_lossy().into_owned(), meta.len() as i64))
    }
    fn audio_sink(&self) -> Box<dyn AudioSink> {
        (self.sink_factory)()
    }
    fn media_opener(&self) -> Arc<dyn MediaOpener> {
        Arc::new(FileMediaOpener)
    }
    fn request(&self, request: PlatformRequest, respond: Responder) {
        let handler = self.request_handler.lock().unwrap().clone();
        match handler {
            Some(h) => h(request, respond),
            None => match request {
                PlatformRequest::StoragePermission | PlatformRequest::LockscreenAccess => {
                    respond(PlatformResponse::Granted(true))
                }
                _ => respond(PlatformResponse::Cancelled),
            },
        }
    }
    fn show_toast(&self, text: Text) {
        log::info!("toast: {}", text.english());
        self.log.lock().unwrap().toasts.push(text);
    }
    fn open_url(&self, url: &str) -> bool {
        self.log.lock().unwrap().urls.push(url.to_owned());
        true
    }
    fn share(&self, items: &[(String, String)]) -> bool {
        self.log.lock().unwrap().shared.extend_from_slice(items);
        true
    }
    fn copy_to_clipboard(&self, text: &str) {
        self.log.lock().unwrap().clipboard = Some(text.to_owned());
    }
    fn set_indexer_notification(&self, notification: Option<IndexerNotification>, _foreground: bool) {
        self.log.lock().unwrap().indexer_notification = notification;
    }
    fn set_playback_foreground(&self, active: bool) {
        self.log.lock().unwrap().playback_foreground = active;
    }
}
