//! The app runtime: one per process. Owns the settings, music repository, playback manager and
//! image service, and wires them together the way the original's `Auxio`, `IndexingHolder`,
//! `MusicServiceFragment` and `PlaybackServiceFragment` did.

use std::io;
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use musikr::tag::set_collation_locale;
use musikr::{IndexingProgress, Library};
use playback::service::{PlaybackService, StartReason};
use playback::{
    DeferredPlayback, Parent, PlaybackConfig, PlaybackEvent, PlaybackListener, PlaybackStateManager, Progression,
    QueueChange, QueueList, RepeatMode, SavedState,
};

use crate::image::ImageService;
use crate::music::{IndexingState, MusicEvent, MusicRepository};
use crate::platform::{IndexerNotification, Platform, WatchHandle};
use crate::player::{CommandFactory, LibraryHost, SongTrack};
use crate::settings::{AppSettings, SettingChange, classify, keys};
use crate::text::{Localizer, Text};
use crate::util::{EventBus, Subscription};

/// The playback manager type used by the app.
pub type Playback = PlaybackStateManager<SongTrack>;

/// Everything that happens in the runtime, for view models and platform glue.
#[derive(Clone, Debug)]
pub enum AppEvent {
    /// A music repository event.
    Music(MusicEvent),
    /// A setting changed.
    Setting {
        /// The key.
        key: String,
        /// What it affects.
        change: SettingChange,
    },
    /// A playback event.
    Playback(PlaybackEvent<SongTrack>),
}

/// How the app was launched (`MainActivity.startIntentAction`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LaunchAction {
    /// A normal launch: restore the saved playback state.
    None,
    /// The "shuffle all" shortcut.
    ShuffleAll,
    /// `ACTION_VIEW` of an audio file.
    Open(String),
}

struct Inner {
    platform: Arc<dyn Platform>,
    localizer: Arc<dyn Localizer>,
    settings: AppSettings,
    music: MusicRepository,
    playback: Playback,
    images: ImageService,
    events: EventBus<AppEvent>,
    subscriptions: Mutex<Vec<Subscription>>,
    settings_listener: Mutex<Option<crate::settings::ListenerId>>,
    watch: Mutex<Option<Box<dyn WatchHandle>>>,
    service: Mutex<Option<PlaybackService<SongTrack>>>,
    indexer_last_update: Mutex<Option<Instant>>,
}

/// The app runtime. Cheap to clone.
#[derive(Clone)]
pub struct AppRuntime {
    inner: Arc<Inner>,
}

struct ForwardListener(Weak<Inner>);

impl ForwardListener {
    fn emit(&self, e: PlaybackEvent<SongTrack>) {
        if let Some(inner) = self.0.upgrade() {
            AppRuntime { inner }.on_playback_event(e);
        }
    }
}

impl PlaybackListener<SongTrack> for ForwardListener {
    fn on_index_moved(&self, index: Option<usize>) {
        self.emit(PlaybackEvent::IndexMoved { index });
    }
    fn on_queue_changed(&self, queue: &QueueList<SongTrack>, index: Option<usize>, change: QueueChange) {
        self.emit(PlaybackEvent::QueueChanged { queue: queue.clone(), index, change });
    }
    fn on_queue_reordered(&self, queue: &QueueList<SongTrack>, index: Option<usize>, is_shuffled: bool) {
        self.emit(PlaybackEvent::QueueReordered { queue: queue.clone(), index, is_shuffled });
    }
    fn on_new_playback(&self, parent: Option<&Parent>, queue: &QueueList<SongTrack>, index: Option<usize>, is_shuffled: bool) {
        self.emit(PlaybackEvent::NewPlayback { parent: parent.cloned(), queue: queue.clone(), index, is_shuffled });
    }
    fn on_progression_changed(&self, progression: Progression) {
        self.emit(PlaybackEvent::ProgressionChanged(progression));
    }
    fn on_repeat_mode_changed(&self, repeat_mode: RepeatMode) {
        self.emit(PlaybackEvent::RepeatModeChanged(repeat_mode));
    }
    fn on_session_ended(&self) {
        self.emit(PlaybackEvent::SessionEnded);
    }
    fn on_audio_effect_session(&self, open: bool, audio_session_id: Option<i32>) {
        self.emit(PlaybackEvent::AudioEffectSession { open, audio_session_id });
    }
    fn on_playback_error(&self, uid: &str, message: &str) {
        self.emit(PlaybackEvent::PlaybackError { uid: uid.to_owned(), message: message.to_owned() });
    }
}

impl AppRuntime {
    /// Create the runtime: open (and migrate) the settings, the music repository and the
    /// playback manager. Nothing is scanned or played until [`start`](Self::start).
    pub fn new(platform: Arc<dyn Platform>) -> io::Result<Self> {
        Self::with_config(platform, PlaybackConfig::default())
    }

    /// Like [`new`](Self::new) with playback tuning (shuffle seed, save delay) for tests. The
    /// settings, data directory and fallback decoder fields are filled in.
    pub fn with_config(platform: Arc<dyn Platform>, mut config: PlaybackConfig) -> io::Result<Self> {
        set_collation_locale(&platform.locale());
        let files = platform.files_dir();
        std::fs::create_dir_all(&files)?;
        let settings = AppSettings::open(&files, Some(&platform.data_dir()), &platform.package_name(), platform.sdk_int())?;
        let music = MusicRepository::new(platform.clone(), settings.clone())?;
        let legacy_queue = platform.data_dir().join("databases").join("playback_persistence.db");
        if let Err(e) = crate::legacy_queue::import_once(&files, &legacy_queue) {
            log::error!("unable to import the legacy queue, will retry next launch: {e}");
        }
        let host = Arc::new(LibraryHost::new(music.clone(), settings.clone(), platform.clone()));
        config.settings = settings.playback();
        config.data_dir = Some(files.clone());
        config.fallback_decoder = platform.fallback_decoder();
        let playback = PlaybackStateManager::new(platform.audio_sink(), host, config);
        let inner = Arc::new(Inner {
            localizer: platform.localizer(),
            platform,
            settings,
            music,
            playback,
            images: ImageService::default(),
            events: EventBus::new(),
            subscriptions: Mutex::new(Vec::new()),
            settings_listener: Mutex::new(None),
            watch: Mutex::new(None),
            service: Mutex::new(None),
            indexer_last_update: Mutex::new(None),
        });
        let rt = AppRuntime { inner };
        rt.wire();
        Ok(rt)
    }

    fn weak(&self) -> Weak<Inner> {
        Arc::downgrade(&self.inner)
    }

    fn wire(&self) {
        let weak = self.weak();
        let music_sub = self.inner.music.subscribe(move |e| {
            if let Some(inner) = weak.upgrade() {
                AppRuntime { inner }.on_music_event(e);
            }
        });
        let weak = self.weak();
        let id = self.inner.settings.add_listener(move |key| {
            if let Some(inner) = weak.upgrade() {
                AppRuntime { inner }.on_setting_changed(key);
            }
        });
        *self.inner.settings_listener.lock().unwrap() = Some(id);
        self.inner.subscriptions.lock().unwrap().push(music_sub);
        self.inner.playback.add_listener(Arc::new(ForwardListener(self.weak())));
    }

    // --- accessors ---

    /// The platform.
    pub fn platform(&self) -> &Arc<dyn Platform> {
        &self.inner.platform
    }
    /// The localizer.
    pub fn localizer(&self) -> &Arc<dyn Localizer> {
        &self.inner.localizer
    }
    /// Resolve text with the platform localizer.
    pub fn resolve(&self, text: &Text) -> String {
        text.resolve(&*self.inner.localizer)
    }
    /// The settings.
    pub fn settings(&self) -> &AppSettings {
        &self.inner.settings
    }
    /// The music repository.
    pub fn music(&self) -> &MusicRepository {
        &self.inner.music
    }
    /// The current library.
    pub fn library(&self) -> Option<Library> {
        self.inner.music.library()
    }
    /// The playback manager.
    pub fn playback(&self) -> &Playback {
        &self.inner.playback
    }
    /// The image service.
    pub fn images(&self) -> &ImageService {
        &self.inner.images
    }
    /// A command factory over the current library.
    pub fn command_factory(&self) -> Option<CommandFactory> {
        Some(CommandFactory::new(
            self.library()?,
            self.inner.settings.clone(),
            self.inner.platform.media_opener(),
            self.inner.playback.is_shuffled(),
        ))
    }

    /// Subscribe to every runtime event.
    #[must_use]
    pub fn subscribe(&self, f: impl Fn(&AppEvent) + Send + Sync + 'static) -> Subscription {
        self.inner.events.subscribe(f)
    }

    // --- lifecycle ---

    /// Start loading music (if not yet requested) and watching the music folders
    /// (`IndexingHolder.attach` + `start`).
    pub fn start(&self) {
        self.start_tracking();
        self.inner.music.start();
        self.update_indexer_notification(true);
    }

    /// Handle an activity launch (`MainActivity.onResume`): perform the launch action, or restore
    /// the saved playback state.
    pub fn launch(&self, action: LaunchAction) {
        self.start_playback_service(StartReason::Activity);
        let deferred = match action {
            LaunchAction::None => DeferredPlayback::RestoreState { play: false, fallback: None },
            LaunchAction::ShuffleAll => DeferredPlayback::ShuffleAll,
            LaunchAction::Open(uri) => DeferredPlayback::Open { uri },
        };
        self.inner.playback.play_deferred(deferred);
    }

    /// The playback service was started (`AuxioService.onStartCommand`).
    pub fn start_playback_service(&self, reason: StartReason) {
        let mut service = self.inner.service.lock().unwrap();
        match service.as_ref() {
            Some(s) => {
                if !matches!(reason, StartReason::Activity) {
                    s.start(reason);
                }
            }
            None => {
                let s = PlaybackService::attach(self.inner.playback.clone());
                if !matches!(reason, StartReason::Activity) {
                    s.start(reason);
                }
                *service = Some(s);
            }
        }
    }

    /// The task was removed (`onTaskRemoved`).
    pub fn handle_task_removed(&self) {
        if let Some(s) = self.inner.service.lock().unwrap().as_ref() {
            s.handle_task_removed();
        } else {
            self.inner.playback.handle_task_removed();
        }
    }

    /// Save playback state synchronously (process teardown).
    pub fn shutdown(&self) {
        self.inner.playback.save_blocking();
        self.inner.music.cancel_index();
        *self.inner.watch.lock().unwrap() = None;
        if let Some(s) = self.inner.service.lock().unwrap().take() {
            s.release();
        }
    }

    /// Request a reload with the cache (`MusicViewModel.refresh`).
    pub fn refresh(&self) {
        self.inner.music.request_index(true);
    }

    /// Request a full rescan (`MusicViewModel.rescan`).
    pub fn rescan(&self) {
        self.inner.music.request_index(false);
    }

    fn start_tracking(&self) {
        let weak = self.weak();
        let on_change: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            if let Some(inner) = weak.upgrade() {
                inner.music.request_index(true);
            }
        });
        let handle = self.inner.platform.watch_music(&self.inner.settings.location_query(), on_change);
        *self.inner.watch.lock().unwrap() = handle;
    }

    // --- event handling ---

    fn on_music_event(&self, e: &MusicEvent) {
        match e {
            MusicEvent::LibraryChanged(changes) => {
                // IndexingHolder.onMusicChanges: drop cached covers, re-resolve the queue.
                self.inner.images.clear();
                if let Some(library) = self.library() {
                    self.reapply_saved_state(&library);
                    // ExoPlaybackStateHolder.onMusicChanges.
                    if changes.device && !library.is_empty() {
                        self.inner.playback.request_action();
                    }
                }
            }
            MusicEvent::IndexingChanged(_) => self.update_indexer_notification(false),
        }
        self.inner.events.emit(&AppEvent::Music(e.clone()));
    }

    fn reapply_saved_state(&self, library: &Library) {
        let Some(saved) = self.inner.playback.to_saved_state() else { return };
        let opener = self.inner.platform.media_opener();
        let heap = saved
            .heap
            .iter()
            .map(|t| {
                t.as_ref().and_then(|t| {
                    let id = library.find_song(&t.music_uid())?;
                    Some(SongTrack::new(library, id, opener.clone()))
                })
            })
            .collect();
        let parent = saved
            .parent
            .as_ref()
            .and_then(|p| crate::player::ParentRef::from_parent(p, library).map(|r| r.to_parent(library)));
        self.inner.playback.apply_saved_state(SavedState { heap, parent, ..saved }, true);
    }

    fn update_indexer_notification(&self, force: bool) {
        let platform = &self.inner.platform;
        match self.inner.music.indexing_state() {
            Some(IndexingState::Indexing(progress)) => {
                let (content, bar) = match progress {
                    IndexingProgress::Indeterminate => {
                        *self.inner.indexer_last_update.lock().unwrap() = None;
                        (Text::res("lng_indexing"), None)
                    }
                    IndexingProgress::Songs { loaded, explored } => {
                        let mut last = self.inner.indexer_last_update.lock().unwrap();
                        if !force && last.is_some_and(|t| t.elapsed() < Duration::from_millis(1500)) {
                            return;
                        }
                        *last = Some(Instant::now());
                        (Text::fmt("fmt_indexing", vec![loaded.into(), explored.into()]), Some((loaded, explored)))
                    }
                };
                platform.set_indexer_notification(
                    Some(IndexerNotification::Indexing { title: Text::res("lbl_indexing"), content, progress: bar }),
                    true,
                );
            }
            _ if self.inner.settings.should_be_observing() => platform.set_indexer_notification(
                Some(IndexerNotification::Observing {
                    title: Text::res("lbl_observing"),
                    content: Text::res("lng_observing"),
                }),
                true,
            ),
            _ => platform.set_indexer_notification(None, false),
        }
    }

    fn on_setting_changed(&self, key: &str) {
        let change = classify(key);
        match change {
            SettingChange::MusicLocations => {
                self.start_tracking();
                self.inner.music.request_index(true);
            }
            SettingChange::IndexingSetting => self.inner.music.request_index(true),
            SettingChange::Observing => {
                if self.inner.music.indexing_state().is_none()
                    || matches!(self.inner.music.indexing_state(), Some(IndexingState::Completed(_)))
                {
                    self.update_indexer_notification(true);
                }
            }
            SettingChange::ImageSettings => {
                self.inner.images.clear();
                // MusicPreferenceFragment reloads music when the cover mode changes.
                if key == keys::COVER_MODE {
                    self.inner.music.request_index(true);
                }
            }
            SettingChange::ReplayGain
            | SettingChange::BarAction
            | SettingChange::PauseOnRepeat
            | SettingChange::Playback => self.inner.playback.set_settings(self.inner.settings.playback()),
            _ => {}
        }
        if key == keys::WITH_HIDDEN {
            // Already an indexing setting; the original also refreshes from the preference.
        }
        self.inner.events.emit(&AppEvent::Setting { key: key.to_owned(), change });
    }

    fn on_playback_event(&self, e: PlaybackEvent<SongTrack>) {
        match &e {
            PlaybackEvent::NewPlayback { .. } => self.inner.platform.set_playback_foreground(true),
            PlaybackEvent::SessionEnded => self.inner.platform.set_playback_foreground(false),
            _ => {}
        }
        self.inner.events.emit(&AppEvent::Playback(e));
        self.inner.platform.update_widgets();
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        if let Some(id) = self.settings_listener.lock().unwrap().take() {
            self.settings.prefs().remove_listener(id);
        }
    }
}
