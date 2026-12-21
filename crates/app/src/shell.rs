//! The desktop shell: [`ShellPlatform`] (the core's `DesktopPlatform` with the app's
//! localizer, locale and snackbar toasts) and the real desktop app ([`run_real`]).

use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use coverture_core::desktop::DesktopPlatform;
use coverture_core::platform::{
    IndexerNotification, LocationInfo, MediaOpener, Platform, PlatformRequest, PlatformResponse, Responder,
};
use coverture_core::runtime::AppRuntime;
use coverture_core::settings::{LocationQuery, SafLocations};
use coverture_core::text::{Localizer, Text};
use musikr::fs::{Explorer, FileOpener, VolumeManager};
use playback::{AudioSink, FallbackDecoder};

/// `DesktopPlatform` + the bundled translations, the chosen locale, toasts shown as
/// snackbars, and simple file "pickers" (a configured folder / file).
pub struct ShellPlatform {
    inner: DesktopPlatform,
    locale: String,
    /// What `PickFolder` answers (desktop has no native folder picker here).
    pub pick_folder: Mutex<Option<String>>,
    /// What `PickPlaylistFile` answers.
    pub pick_playlist: Mutex<Option<String>>,
    /// Directory `CreatePlaylistFile` writes into.
    pub export_dir: Mutex<Option<PathBuf>>,
}

impl ShellPlatform {
    /// Wrap a desktop platform.
    pub fn new(inner: DesktopPlatform, locale: &str) -> Self {
        crate::i18n::set_language(locale);
        ShellPlatform {
            inner,
            locale: locale.to_owned(),
            pick_folder: Mutex::new(None),
            pick_playlist: Mutex::new(None),
            export_dir: Mutex::new(None),
        }
    }

    /// The wrapped platform (toast/URL log).
    pub fn desktop(&self) -> &DesktopPlatform {
        &self.inner
    }
}

impl Platform for ShellPlatform {
    fn package_name(&self) -> String {
        self.inner.package_name()
    }
    fn data_dir(&self) -> PathBuf {
        self.inner.data_dir()
    }
    fn files_dir(&self) -> PathBuf {
        self.inner.files_dir()
    }
    fn cache_dir(&self) -> PathBuf {
        self.inner.cache_dir()
    }
    fn sdk_int(&self) -> Option<u32> {
        self.inner.sdk_int()
    }
    fn locale(&self) -> String {
        self.locale.clone()
    }
    fn localizer(&self) -> Arc<dyn Localizer> {
        crate::i18n::localizer()
    }
    fn file_opener(&self) -> Arc<dyn FileOpener> {
        self.inner.file_opener()
    }
    fn volumes(&self) -> Arc<dyn VolumeManager> {
        self.inner.volumes()
    }
    fn explorer(&self, query: &LocationQuery) -> io::Result<Arc<dyn Explorer>> {
        self.inner.explorer(query)
    }
    fn location_info(&self, uri: &str) -> Option<LocationInfo> {
        self.inner.location_info(uri)
    }
    fn open_location(&self, uri: &str) -> bool {
        self.inner.open_location(uri)
    }
    fn document_path(&self, uri: &str) -> Option<musikr::fs::Path> {
        self.inner.document_path(uri)
    }
    fn query_openable(&self, uri: &str) -> Option<(String, i64)> {
        self.inner.query_openable(uri)
    }
    fn watch_music(
        &self,
        query: &LocationQuery,
        on_change: Arc<dyn Fn() + Send + Sync>,
    ) -> Option<Box<dyn coverture_core::platform::WatchHandle>> {
        self.inner.watch_music(query, on_change)
    }
    fn has_storage_permission(&self) -> bool {
        self.inner.has_storage_permission()
    }
    fn audio_sink(&self) -> Box<dyn AudioSink> {
        self.inner.audio_sink()
    }
    fn fallback_decoder(&self) -> Option<Arc<dyn FallbackDecoder>> {
        self.inner.fallback_decoder()
    }
    fn media_opener(&self) -> Arc<dyn MediaOpener> {
        self.inner.media_opener()
    }
    fn request(&self, request: PlatformRequest, respond: Responder) {
        match request {
            PlatformRequest::PickFolder { .. } => match self.pick_folder.lock().unwrap().clone() {
                Some(f) => respond(PlatformResponse::Uri(f)),
                None => {
                    crate::ui::post_toast(Text::res("err_no_app"));
                    respond(PlatformResponse::Cancelled)
                }
            },
            PlatformRequest::PickPlaylistFile => match self.pick_playlist.lock().unwrap().clone() {
                Some(f) => respond(PlatformResponse::Uri(f)),
                None => {
                    crate::ui::post_toast(Text::res("err_no_app"));
                    respond(PlatformResponse::Cancelled)
                }
            },
            PlatformRequest::CreatePlaylistFile { suggested_name, .. } => {
                match self.export_dir.lock().unwrap().clone() {
                    Some(dir) => respond(PlatformResponse::Uri(dir.join(suggested_name).to_string_lossy().into_owned())),
                    None => respond(PlatformResponse::Cancelled),
                }
            }
            other => self.inner.request(other, respond),
        }
    }
    fn show_toast(&self, text: Text) {
        crate::ui::post_toast(text.clone());
        self.inner.show_toast(text);
    }
    fn open_url(&self, url: &str) -> bool {
        log::info!("open url: {url}");
        self.inner.open_url(url)
    }
    fn share(&self, items: &[(String, String)]) -> bool {
        self.inner.share(items)
    }
    fn copy_to_clipboard(&self, text: &str) {
        self.inner.copy_to_clipboard(text)
    }
    fn open_equalizer(&self, audio_session_id: Option<i32>) -> bool {
        self.inner.open_equalizer(audio_session_id)
    }
    fn set_indexer_notification(&self, notification: Option<IndexerNotification>, foreground: bool) {
        self.inner.set_indexer_notification(notification, foreground)
    }
    fn set_playback_foreground(&self, active: bool) {
        self.inner.set_playback_foreground(active)
    }
}

/// Point the runtime at a music folder (SAF-style "file picker" locations on desktop).
pub fn set_music_folder(rt: &AppRuntime, folder: &Path) {
    let s = rt.settings();
    let current = s.saf_locations();
    let uri = folder.to_string_lossy().into_owned();
    if current.sources != [uri.clone()] {
        s.set_saf_locations(&SafLocations { sources: vec![uri], ..current });
    }
    s.set_location_mode(coverture_core::model::LocationMode::Saf);
}

/// `coverture-desktop` on the real core: `coverture-desktop [MUSIC_DIR] [--data DIR]
/// [--locale TAG] [--dark|--light]`. Without a music folder, the saved locations (or `~/Music`).
pub fn run_real() -> Result<(), Box<dyn std::error::Error>> {
    use slint::ComponentHandle;
    let args: Vec<String> = std::env::args().skip(1).collect();
    let value = |f: &str| args.iter().position(|a| a == f).and_then(|i| args.get(i + 1)).cloned();
    let music = args
        .iter()
        .enumerate()
        .find(|(i, a)| !a.starts_with("--") && (*i == 0 || !args[*i - 1].starts_with("--")))
        .map(|(_, a)| PathBuf::from(a));
    let data = value("--data").map(PathBuf::from).unwrap_or_else(|| {
        let base = std::env::var_os("LOCALAPPDATA")
            .or_else(|| std::env::var_os("XDG_DATA_HOME"))
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        base.join("coverture-desktop")
    });
    std::fs::create_dir_all(&data)?;
    let locale = value("--locale").or_else(|| std::env::var("COVERTURE_LOCALE").ok()).unwrap_or_else(|| "en".into());
    let platform = Arc::new(ShellPlatform::new(DesktopPlatform::new(&data), &locale));
    if let Some(m) = &music {
        *platform.pick_folder.lock().unwrap() = Some(m.to_string_lossy().into_owned());
        *platform.export_dir.lock().unwrap() = Some(m.clone());
    }
    let rt = AppRuntime::new(platform.clone())?;
    match &music {
        Some(m) => set_music_folder(&rt, m),
        None if rt.settings().saf_locations().sources.is_empty() => {
            if let Some(m) = DesktopPlatform::default_music_dir() {
                set_music_folder(&rt, &m);
            }
        }
        None => {}
    }
    if args.iter().any(|a| a == "--dark") {
        rt.settings().set_theme(2);
    } else if args.iter().any(|a| a == "--light") {
        rt.settings().set_theme(1);
    }
    let ui = crate::ui::MainUi::with_options(&rt, crate::ui::UiOptions { locale: Some(locale), ..Default::default() })?;
    rt.start();
    rt.launch(coverture_core::runtime::LaunchAction::None);
    ui.window().run()?;
    rt.shutdown();
    Ok(())
}
