//! The interface between the app logic and the operating system.
//!
//! `crates/android` implements [`Platform`] with JNI (SAF/MediaStore, AudioTrack, MediaCodec,
//! notifications, pickers...); [`crate::desktop::DesktopPlatform`] implements it with `std::fs`
//! for the desktop build and tests.

use std::io;
use std::path::PathBuf;
use std::sync::Arc;

use musikr::fs::{Explorer, FileOpener, VolumeManager};
use playback::{AudioSink, FallbackDecoder, MediaSource};

use crate::settings::LocationQuery;
use crate::text::{Localizer, Text};

/// A music folder as the platform understands it (`Location`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocationInfo {
    /// The tree URI (on desktop: an absolute folder path).
    pub uri: String,
    /// A display path (`Path.resolve`: `<volume>/<components>`).
    pub display: String,
    /// Whether the location is on a "third party" provider (no file system path); such
    /// locations cannot be used as MediaStore filters.
    pub third_party: bool,
}

/// An asynchronous request to the platform UI (pickers, permission prompts).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlatformRequest {
    /// `ACTION_OPEN_DOCUMENT_TREE`; `local_only` hides third-party providers (MediaStore filters).
    PickFolder {
        /// Restrict to local storage.
        local_only: bool,
    },
    /// `ACTION_OPEN_DOCUMENT` for a playlist file to import.
    PickPlaylistFile,
    /// `ACTION_CREATE_DOCUMENT` for a playlist export.
    CreatePlaylistFile {
        /// Suggested file name.
        suggested_name: String,
        /// MIME type (`audio/x-mpegurl`).
        mime_type: String,
    },
    /// Request the storage/audio read permission.
    StoragePermission,
    /// Request what the lockscreen player needs (notifications, full-screen intents).
    LockscreenAccess,
}

/// The answer to a [`PlatformRequest`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlatformResponse {
    /// A picked document or tree URI.
    Uri(String),
    /// A permission decision.
    Granted(bool),
    /// Cancelled, or no app can handle the request (the original shows `err_no_app`).
    Cancelled,
}

/// Callback for a [`PlatformRequest`].
pub type Responder = Box<dyn FnOnce(PlatformResponse) + Send>;

/// The indexer notification (`IndexingNotification` / `ObservingNotification`).
#[derive(Clone, Debug, PartialEq)]
pub enum IndexerNotification {
    /// Loading: title `lbl_indexing`, content text, determinate progress if known.
    Indexing {
        /// `lbl_indexing`.
        title: Text,
        /// `lng_indexing` or `fmt_indexing`.
        content: Text,
        /// `(loaded, explored)` for a determinate bar.
        progress: Option<(usize, usize)>,
    },
    /// Watching the library: title `lbl_observing`, text `lng_observing`.
    Observing {
        /// Title.
        title: Text,
        /// Content.
        content: Text,
    },
}

/// Something that stops a file-system watch when dropped.
pub trait WatchHandle: Send {}

impl<T: Send> WatchHandle for T {}

/// Opens song media (the `uri` of a musikr `Song`) for playback.
pub trait MediaOpener: Send + Sync {
    /// Open the audio data.
    fn open_media(&self, uri: &str) -> io::Result<Box<dyn MediaSource>>;
}

/// Platform services.
pub trait Platform: Send + Sync + 'static {
    // --- identity & storage ---

    /// The application id (used for the SharedPreferences file name and Android Auto ids).
    fn package_name(&self) -> String;
    /// The app's private data root (contains `shared_prefs/` and `databases/` on Android).
    fn data_dir(&self) -> PathBuf;
    /// The private files directory (settings, caches, playlists, covers, playback state).
    fn files_dir(&self) -> PathBuf;
    /// The cache directory.
    fn cache_dir(&self) -> PathBuf;
    /// The Android API level, or `None` elsewhere.
    fn sdk_int(&self) -> Option<u32> {
        None
    }
    /// The BCP-47 locale, used for name collation.
    fn locale(&self) -> String {
        "en".to_owned()
    }
    /// Translated strings. Defaults to English.
    fn localizer(&self) -> Arc<dyn Localizer> {
        Arc::new(crate::text::EnglishLocalizer)
    }

    // --- music access ---

    /// Opens files for tag extraction, playlist import/export and covers.
    fn file_opener(&self) -> Arc<dyn FileOpener>;
    /// The storage volumes.
    fn volumes(&self) -> Arc<dyn VolumeManager>;
    /// Build the explorer for a location query. SAF locations the app has lost access to must be
    /// skipped.
    fn explorer(&self, query: &LocationQuery) -> io::Result<Arc<dyn Explorer>>;
    /// Describe a location URI (`Location.Unopened.from`).
    fn location_info(&self, uri: &str) -> Option<LocationInfo>;
    /// Take persistent access to a picked tree (`Location.Unopened.open`). Returns whether the
    /// location can now be read.
    fn open_location(&self, uri: &str) -> bool {
        self.location_info(uri).is_some()
    }
    /// Resolve a picked document URI to a musikr path (for M3U relative paths).
    fn document_path(&self, uri: &str) -> Option<musikr::fs::Path>;
    /// `OpenableColumns.DISPLAY_NAME` and `SIZE` of a URI (for "open with").
    fn query_openable(&self, uri: &str) -> Option<(String, i64)>;
    /// Watch the music locations for changes (`fs.track`), calling `on_change` on any change.
    /// `None` if unsupported.
    fn watch_music(&self, query: &LocationQuery, on_change: Arc<dyn Fn() + Send + Sync>) -> Option<Box<dyn WatchHandle>> {
        let _ = (query, on_change);
        None
    }
    /// Whether the storage permission needed for MediaStore mode is granted.
    fn has_storage_permission(&self) -> bool {
        true
    }

    // --- playback ---

    /// The audio output.
    fn audio_sink(&self) -> Box<dyn AudioSink>;
    /// A platform decoder for formats symphonia cannot play.
    fn fallback_decoder(&self) -> Option<Arc<dyn FallbackDecoder>> {
        None
    }
    /// Opens song media.
    fn media_opener(&self) -> Arc<dyn MediaOpener>;
    /// Whether the lockscreen player can show its full-screen notification
    /// (`POST_NOTIFICATIONS` on API 33+, `canUseFullScreenIntent` on API 34+).
    fn can_show_full_screen(&self) -> bool {
        false
    }
    /// Whether the keyguard is locked.
    fn is_keyguard_locked(&self) -> bool {
        false
    }

    // --- UI services ---

    /// Ask the platform UI for something; `respond` is called exactly once.
    fn request(&self, request: PlatformRequest, respond: Responder) {
        let _ = request;
        respond(PlatformResponse::Cancelled);
    }
    /// Show a short toast.
    fn show_toast(&self, text: Text) {
        log::info!("toast: {}", text.english());
    }
    /// Open a URL in the browser. Returns `false` if no app can (the original toasts
    /// `err_no_app`).
    fn open_url(&self, url: &str) -> bool {
        let _ = url;
        false
    }
    /// Share song files (`Intent.ACTION_SEND(_MULTIPLE)` with their URIs and MIME types).
    fn share(&self, items: &[(String, String)]) -> bool {
        let _ = items;
        false
    }
    /// Copy text to the clipboard (error details dialog).
    fn copy_to_clipboard(&self, text: &str) {
        let _ = text;
    }
    /// Open the system equalizer for an audio session. Returns `false` if none is available.
    fn open_equalizer(&self, audio_session_id: Option<i32>) -> bool {
        let _ = audio_session_id;
        false
    }

    // --- services & notifications ---

    /// Show, update or remove (`None`) the indexer notification; `foreground` asks to keep the
    /// process in the foreground while it is shown (only while indexing).
    fn set_indexer_notification(&self, notification: Option<IndexerNotification>, foreground: bool) {
        let _ = (notification, foreground);
    }
    /// The playback session became active (`true`) or ended (`false`): start or stop the
    /// foreground media service.
    fn set_playback_foreground(&self, active: bool) {
        let _ = active;
    }
    /// Post the lockscreen full-screen notification (`LockscreenTrigger`).
    fn show_lockscreen_player(&self, title: &str) {
        let _ = title;
    }
    /// Widget state changed; re-render the home screen widgets.
    fn update_widgets(&self) {}
}
