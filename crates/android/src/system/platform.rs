//! [`AndroidPlatform`]: `coverture_core::Platform` on the Android framework.

use std::io;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

use coverture_core::platform::{IndexerNotification, LocationInfo, MediaOpener, Platform, PlatformRequest, Responder, WatchHandle};
use coverture_core::settings::LocationQuery;
use coverture_core::text::{Localizer, Text};
use musikr::fs::documents::DocumentPaths;
use musikr::fs::mediastore::{MediaStoreExplorer, MediaStoreQuery};
use musikr::fs::saf::{SafExplorer, SafLocation, SafQuery};
use musikr::fs::{Explorer, FileOpener, VolumeKind, VolumeManager};
use playback::{AudioSink, FallbackDecoder};

use crate::audio::{AudioTrackSink, MediaCodecDecoder};
use crate::rt;

use super::storage::{self, AndroidFileOpener, AndroidMediaStore, AndroidVolumes, MusicWatch, SafProvider};
use super::{jx, requests, res, service};

struct Dirs {
    files: PathBuf,
    cache: PathBuf,
    data: PathBuf,
}

/// The Android implementation of [`Platform`].
pub struct AndroidPlatform {
    localizer: Arc<dyn Localizer>,
    volumes: Arc<AndroidVolumes>,
    opener: Arc<AndroidFileOpener>,
    dirs: OnceLock<Dirs>,
}

impl AndroidPlatform {
    pub(super) fn new(localizer: Option<Arc<dyn Localizer>>) -> Self {
        AndroidPlatform {
            localizer: localizer.unwrap_or_else(|| Arc::new(res::AndroidLocalizer::default())),
            volumes: Arc::new(AndroidVolumes::default()),
            opener: Arc::new(AndroidFileOpener),
            dirs: OnceLock::new(),
        }
    }

    fn dirs(&self) -> &Dirs {
        self.dirs.get_or_init(|| {
            rt::try_with_env(|env| {
                let files = rt::files_dir(env)?;
                let cache = rt::cache_dir(env)?;
                let data = {
                    let f = env.call_method(rt::context()?, "getDataDir", "()Ljava/io/File;", &[])?.l()?;
                    let p = env.call_method(&f, "getAbsolutePath", "()Ljava/lang/String;", &[])?.l()?;
                    PathBuf::from(rt::jstring(env, &p)?)
                };
                Ok(Dirs { files, cache, data })
            })
            .unwrap_or_else(|| {
                let data = PathBuf::from(format!("/data/data/{}", jx::package()));
                Dirs { files: data.join("files"), cache: data.join("cache"), data }
            })
        })
    }

    fn document_paths(&self) -> DocumentPaths {
        let volumes: Arc<dyn VolumeManager> = self.volumes.clone();
        DocumentPaths::new(volumes, None)
    }
}

impl Platform for AndroidPlatform {
    fn package_name(&self) -> String {
        jx::package().to_owned()
    }
    fn data_dir(&self) -> PathBuf {
        self.dirs().data.clone()
    }
    fn files_dir(&self) -> PathBuf {
        self.dirs().files.clone()
    }
    fn cache_dir(&self) -> PathBuf {
        self.dirs().cache.clone()
    }
    fn sdk_int(&self) -> Option<u32> {
        Some(rt::sdk_int() as u32)
    }
    fn locale(&self) -> String {
        rt::try_with_env(|env| {
            let l = env.call_static_method("java/util/Locale", "getDefault", "()Ljava/util/Locale;", &[])?.l()?;
            let t = env.call_method(&l, "toLanguageTag", "()Ljava/lang/String;", &[])?.l()?;
            rt::jstring(env, &t)
        })
        .unwrap_or_else(|| "en".into())
    }
    fn localizer(&self) -> Arc<dyn Localizer> {
        self.localizer.clone()
    }

    // --- music access ---

    fn file_opener(&self) -> Arc<dyn FileOpener> {
        self.opener.clone()
    }
    fn volumes(&self) -> Arc<dyn VolumeManager> {
        self.volumes.clone()
    }
    fn explorer(&self, query: &LocationQuery) -> io::Result<Arc<dyn Explorer>> {
        let paths = self.document_paths();
        match query {
            LocationQuery::Saf(q) => {
                let sources = q
                    .sources
                    .iter()
                    .filter(|uri| {
                        // Locations we lost access to are skipped (Location.Unopened.open).
                        let ok = storage::has_persisted_access(uri);
                        if !ok {
                            log::warn!("no access to music location {uri}; skipped");
                        }
                        ok
                    })
                    .map(|uri| SafLocation { tree_uri: uri.clone(), path: paths.location_path(uri) })
                    .collect();
                let exclude = q.exclude.iter().map(|uri| paths.location_path(uri)).collect();
                let query = SafQuery { sources, exclude, with_hidden: q.with_hidden, multithread: q.multithread };
                Ok(Arc::new(SafExplorer::new(Arc::new(SafProvider), query)))
            }
            LocationQuery::MediaStore(q) => {
                let filtered = q.filtered.iter().map(|uri| paths.location_path(uri)).collect();
                let volumes: Arc<dyn VolumeManager> = self.volumes.clone();
                let query = MediaStoreQuery { mode: q.mode, filtered, exclude_non_music: q.exclude_non_music };
                Ok(Arc::new(MediaStoreExplorer::new(AndroidMediaStore, volumes, query)))
            }
        }
    }
    fn location_info(&self, uri: &str) -> Option<LocationInfo> {
        if !uri.starts_with("content://") {
            return None;
        }
        let path = self.document_paths().location_path(uri);
        let third_party = matches!(path.volume.kind, VolumeKind::ThirdParty { .. });
        let display = if third_party {
            storage::document_display_name(uri).unwrap_or_else(|| uri.to_owned())
        } else {
            path.resolve()
        };
        Some(LocationInfo { uri: uri.to_owned(), display, third_party })
    }
    fn open_location(&self, uri: &str) -> bool {
        storage::take_persisted_access(uri)
    }
    fn document_path(&self, uri: &str) -> Option<musikr::fs::Path> {
        Some(self.document_paths().document_path(uri))
    }
    fn query_openable(&self, uri: &str) -> Option<(String, i64)> {
        storage::query_openable(uri)
    }
    fn watch_music(&self, query: &LocationQuery, on_change: Arc<dyn Fn() + Send + Sync>) -> Option<Box<dyn WatchHandle>> {
        let uris: Vec<String> = match query {
            LocationQuery::Saf(q) => q.sources.clone(),
            LocationQuery::MediaStore(_) => vec![storage::MEDIA_STORE_WATCH_URI.to_owned()],
        };
        MusicWatch::new(&uris, on_change).map(|w| Box::new(w) as Box<dyn WatchHandle>)
    }
    fn has_storage_permission(&self) -> bool {
        rt::try_with_env(|env| Ok(jx::has_permission(env, requests::storage_permission()))).unwrap_or(false)
    }

    // --- playback ---

    fn audio_sink(&self) -> Box<dyn AudioSink> {
        match AudioTrackSink::new() {
            Ok(s) => Box::new(s),
            Err(e) => {
                log::error!("no AudioTrack sink ({e}); playing silently");
                Box::new(playback::engine::NullSink::realtime(1.0, std::time::Duration::from_millis(100)))
            }
        }
    }
    fn fallback_decoder(&self) -> Option<Arc<dyn FallbackDecoder>> {
        Some(Arc::new(MediaCodecDecoder::new()))
    }
    fn media_opener(&self) -> Arc<dyn MediaOpener> {
        self.opener.clone()
    }
    fn can_show_full_screen(&self) -> bool {
        super::lockscreen::can_show_full_screen()
    }
    fn is_keyguard_locked(&self) -> bool {
        super::lockscreen::is_keyguard_locked()
    }

    // --- UI services ---

    fn request(&self, request: PlatformRequest, respond: Responder) {
        requests::request(request, respond);
    }
    fn show_toast(&self, text: Text) {
        // The system shows its own copy notice from Android 13 (ErrorDetailsDialog).
        if text.key() == Some("lbl_copied") && rt::sdk_int() >= 33 {
            return;
        }
        requests::show_toast(text.resolve(&*self.localizer));
    }
    fn open_url(&self, url: &str) -> bool {
        requests::open_url(url)
    }
    fn share(&self, items: &[(String, String)]) -> bool {
        requests::share(items, &*self.localizer)
    }
    fn copy_to_clipboard(&self, text: &str) {
        requests::copy_to_clipboard(text);
    }
    fn open_equalizer(&self, audio_session_id: Option<i32>) -> bool {
        requests::open_equalizer(audio_session_id)
    }

    // --- services & notifications ---

    fn set_indexer_notification(&self, notification: Option<IndexerNotification>, foreground: bool) {
        service::set_indexer_notification(notification, foreground);
    }
    fn set_playback_foreground(&self, active: bool) {
        service::set_playback_foreground(active);
    }
    fn show_lockscreen_player(&self, title: &str) {
        super::lockscreen::post_launch_notification(title);
    }
    fn update_widgets(&self) {
        super::widgets::request_update();
    }
}
