//! `AuxioService`: the playback / browser service (`AuxioService`, `PlaybackServiceFragment`,
//! `MusicServiceFragment`, `SystemPlaybackReceiver`, `IndexerNotifications`), plus the
//! process-wide playback glue the original's `ExoPlaybackStateHolder` did (audio focus, wake
//! lock, audio effect sessions).

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use coverture_core::music::MusicEvent;
use coverture_core::platform::IndexerNotification;
use coverture_core::runtime::{AppEvent, AppRuntime};
use coverture_core::settings::SettingChange;
use coverture_core::util::Subscription;
use coverture_core::vm::auto::{self, actions};
use jni::JNIEnv;
use jni::objects::{GlobalRef, JObject, JValue};
use playback::PlaybackEvent;
use playback::service::StartReason;

use crate::audio::{AudioFocus, FocusPlayer, broadcast_audio_effect_session};
use crate::callbacks::Receiver;
use crate::components::ServiceHooks;
use crate::main_thread::post_to_main;
use crate::rt::{self, JResult, LogErr};

use super::session::{PLAYBACK_NOTIFICATION_CODE, Session};
use super::{browser, jx, lockscreen, res, widgets};

/// `IntegerTable.INDEXER_NOTIFICATION_CODE`.
const INDEXER_NOTIFICATION_CODE: i32 = 0xA0A1;
/// `IntegerTable.START_ID_*`.
pub const START_ID_ACTIVITY: i32 = 0xA050;
pub const START_ID_TASKER: i32 = 0xA051;
pub const START_ID_MEDIA_BUTTON: i32 = 0xA052;

/// `AuxioService.ACTION_START`.
pub fn action_start() -> String {
    format!("{}.service.START", jx::package())
}
/// `AuxioService.INTENT_KEY_START_ID`.
pub fn key_start_id() -> String {
    format!("{}.service.START_ID", jx::package())
}
/// Marks a start made with `startForegroundService`: for those the service must call
/// `startForeground` (even if it then has nothing to show), or Android 8+ kills the app with
/// "did not then call Service.startForeground()".
pub fn key_foreground_start() -> String {
    format!("{}.service.FOREGROUND_START", jx::package())
}

/// `startForegroundService` on API 26+ (marking the intent with [`key_foreground_start`]),
/// `startService` before.
pub fn start_service_intent(env: &mut JNIEnv, ctx: &JObject, intent: &JObject) -> JResult<()> {
    let method = if rt::sdk_int() >= 26 {
        jx::put_extra_bool(env, intent, &key_foreground_start(), true)?;
        "startForegroundService"
    } else {
        "startService"
    };
    env.call_method(ctx, method, "(Landroid/content/Intent;)Landroid/content/ComponentName;", &[JValue::Object(intent)])?;
    Ok(())
}
fn indexer_channel_id() -> String {
    format!("{}.channel.INDEXER", jx::package())
}
/// `WidgetProvider.ACTION_WIDGET_UPDATE`.
pub fn action_widget_update() -> String {
    format!("{}.action.WIDGET_UPDATE", jx::package())
}

/// `AuxioService.isForeground` (the Tasker runner waits for it).
static IS_FOREGROUND: AtomicBool = AtomicBool::new(false);

/// Whether the service is currently in the foreground (readable from any thread).
pub fn is_foreground() -> bool {
    IS_FOREGROUND.load(Ordering::SeqCst)
}

/// What changed (`ForegroundListener.Change`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    MediaSession,
    IndexerNotification,
}

// ---------------------------------------------------------------------------------------------
// Process-wide playback glue (runs with the runtime, service or not)
// ---------------------------------------------------------------------------------------------

struct Glue {
    focus: AudioFocus,
    wake_lock: Mutex<Option<GlobalRef>>,
    indexer_wake_lock: Mutex<Option<GlobalRef>>,
    _sub: Subscription,
}

static GLUE: OnceLock<Glue> = OnceLock::new();
/// The next "not playing" progression was caused by a focus loss, not by the user.
static PAUSED_BY_FOCUS: AtomicBool = AtomicBool::new(false);
/// The latest indexer notification requested by the runtime.
static INDEXER: Mutex<Option<IndexerNotification>> = Mutex::new(None);

struct RuntimeFocus(AppRuntime);

impl FocusPlayer for RuntimeFocus {
    fn is_playing(&self) -> bool {
        self.0.playback().progression().is_playing
    }
    fn set_playing(&self, playing: bool) {
        if !playing {
            PAUSED_BY_FOCUS.store(true, Ordering::SeqCst);
        }
        self.0.playback().set_playing(playing);
    }
    fn set_focus_volume(&self, volume: f32) {
        self.0.playback().set_duck_volume(volume);
    }
}

/// Called once when the runtime is created.
pub(super) fn wire_runtime(rt: &AppRuntime) {
    let focus = AudioFocus::new(Arc::new(RuntimeFocus(rt.clone())));
    let weak_rt = rt.clone();
    let sub = rt.subscribe(move |e| {
        let AppEvent::Playback(e) = e else { return };
        match e {
            PlaybackEvent::ProgressionChanged(p) => {
                let playing = p.is_playing;
                let rt = weak_rt.clone();
                post_to_main(move || on_play_state(&rt, playing));
            }
            PlaybackEvent::AudioEffectSession { open, audio_session_id: Some(id) } => {
                // Through the main thread's FIFO queue, so open/close broadcasts go out in the
                // order they happened (a thread per broadcast could reorder them and leave an
                // equalizer app thinking a session is closed while it plays).
                let (open, id) = (*open, *id);
                post_to_main(move || {
                    let _ = broadcast_audio_effect_session(open, id);
                });
            }
            PlaybackEvent::SessionEnded => post_to_main(|| {
                if let Some(g) = GLUE.get() {
                    g.focus.abandon();
                    set_wake_lock(&g.wake_lock, false, "ExoPlayer:WakeLockManager", None);
                }
            }),
            _ => {}
        }
    });
    let _ = GLUE.set(Glue { focus, wake_lock: Mutex::new(None), indexer_wake_lock: Mutex::new(None), _sub: sub });
}

/// The play state [`on_play_state`] last saw (main thread only, atomic for `static` use).
static LAST_PLAYING: AtomicBool = AtomicBool::new(false);

/// Runs (on the main thread, in event order) for every progression change; only play-state
/// *edges* touch audio focus. A single pause produces several "not playing" progressions (the
/// pause itself, then e.g. the engine settling the position), and treating each as a pause
/// made the second one look like a user pause, cancelling the resume after a transient focus
/// loss (a call, a navigation prompt).
fn on_play_state(rt: &AppRuntime, playing: bool) {
    let Some(g) = GLUE.get() else { return };
    // WAKE_MODE_LOCAL: a partial wake lock while playing.
    set_wake_lock(&g.wake_lock, playing, "ExoPlayer:WakeLockManager", None);
    if LAST_PLAYING.swap(playing, Ordering::SeqCst) == playing {
        return;
    }
    if playing {
        PAUSED_BY_FOCUS.store(false, Ordering::SeqCst);
        if !g.focus.has_focus() && !g.focus.request() {
            log::info!("audio focus denied; pausing");
            rt.playback().set_playing(false);
        }
    } else if !PAUSED_BY_FOCUS.swap(false, Ordering::SeqCst) {
        g.focus.on_user_pause();
    }
}

fn set_wake_lock(slot: &Mutex<Option<GlobalRef>>, held: bool, tag: &str, timeout_ms: Option<i64>) {
    let mut slot = slot.lock().unwrap();
    let _ = rt::with_env(|env| {
        if slot.is_none() {
            let pm = rt::system_service(env, "power")?;
            let t = jx::js(env, tag)?;
            let wl = env.call_method(&pm, "newWakeLock", "(ILjava/lang/String;)Landroid/os/PowerManager$WakeLock;", &[JValue::Int(1), JValue::Object(&t)])?.l()?;
            env.call_method(&wl, "setReferenceCounted", "(Z)V", &[JValue::Bool(0)])?;
            *slot = Some(env.new_global_ref(wl)?);
        }
        let wl = slot.as_ref().unwrap().as_obj();
        let is_held = env.call_method(wl, "isHeld", "()Z", &[])?.z()?;
        match (held, timeout_ms) {
            (true, Some(t)) => {
                env.call_method(wl, "acquire", "(J)V", &[JValue::Long(t)])?;
            }
            (true, None) if !is_held => {
                env.call_method(wl, "acquire", "()V", &[])?;
            }
            (false, _) if is_held => {
                env.call_method(wl, "release", "()V", &[])?;
            }
            _ => {}
        }
        Ok(())
    });
}

// ---------------------------------------------------------------------------------------------
// Platform entry points (any thread)
// ---------------------------------------------------------------------------------------------

/// [`coverture_core::Platform::set_playback_foreground`].
pub fn set_playback_foreground(active: bool) {
    post_to_main(move || match current() {
        Some(s) => s.update_foreground(Change::MediaSession),
        None if active => start_service_internally(),
        None => {}
    });
}

/// [`coverture_core::Platform::set_indexer_notification`].
pub fn set_indexer_notification(notification: Option<IndexerNotification>, _foreground: bool) {
    // IndexingHolder: hold a wake lock while loading (renewed with each update).
    if let Some(g) = GLUE.get() {
        let indexing = matches!(notification, Some(IndexerNotification::Indexing { .. }));
        let tag = format!("{}:IndexingComponent", jx::package());
        set_wake_lock(&g.indexer_wake_lock, indexing, &tag, indexing.then_some(60_000));
    }
    *INDEXER.lock().unwrap() = notification;
    post_to_main(|| {
        if let Some(s) = current() {
            s.update_foreground(Change::IndexerNotification);
        }
    });
}

/// Playback started without a running service (e.g. from the activity before the service was
/// created): start it so it can go foreground.
fn start_service_internally() {
    let Some(rt) = super::existing_runtime() else { return };
    if !rt.playback().session_ongoing() {
        return;
    }
    let _ = rt::with_env(|env| {
        let i = jx::component_intent(env, jx::SERVICE, Some(&action_start()))?;
        jx::put_extra_int(env, &i, &key_start_id(), START_ID_ACTIVITY)?;
        jx::try_java(env, "starting the playback service", |env| start_service_intent(env, rt::context()?, &i));
        Ok(())
    });
}

// ---------------------------------------------------------------------------------------------
// The service
// ---------------------------------------------------------------------------------------------

thread_local! {
    static CURRENT: RefCell<Option<Rc<Service>>> = const { RefCell::new(None) };
}

/// The live service, if any (main thread).
pub fn current() -> Option<Rc<Service>> {
    CURRENT.with(|c| c.borrow().clone())
}

pub struct Service {
    obj: GlobalRef,
    rt: AppRuntime,
    pub session: Session,
    browser: browser::Browser,
    _receiver: Option<Receiver>,
    lockscreen: Option<lockscreen::Trigger>,
    sub: RefCell<Option<Subscription>>,
    is_foreground: Cell<bool>,
}

pub(super) fn new_service_hooks() -> Rc<dyn ServiceHooks> {
    Rc::new(Hooks)
}

struct Hooks;

impl ServiceHooks for Hooks {
    fn on_create(&self, env: &mut JNIEnv, service: &JObject) {
        let Some(rt) = super::runtime() else {
            log::error!("AuxioService without a runtime");
            return;
        };
        match Service::create(env, service, &rt) {
            Ok(s) => {
                let s = Rc::new(s);
                CURRENT.with(|c| *c.borrow_mut() = Some(s.clone()));
                s.attach();
            }
            Err(e) => rt::log_error(env, "creating the playback service", &e),
        }
    }

    fn on_destroy(&self, env: &mut JNIEnv, _service: &JObject) {
        if let Some(s) = CURRENT.with(|c| c.borrow_mut().take()) {
            s.release(env);
        }
        IS_FOREGROUND.store(false, Ordering::SeqCst);
    }

    fn on_task_removed(&self, _env: &mut JNIEnv, _service: &JObject, _root_intent: &JObject) {
        if let Some(s) = current() {
            s.rt.handle_task_removed();
        }
    }

    fn on_start_command(&self, env: &mut JNIEnv, service: &JObject, intent: &JObject, _flags: i32, _start_id: i32) -> Option<i32> {
        let foreground_start = rt::sdk_int() >= 26 && jx::bool_extra(env, intent, &key_foreground_start(), false).unwrap_or(false);
        match current() {
            Some(s) => s.handle_start(env, intent, Start::Command { foreground: foreground_start }),
            None => {
                // The service failed to initialize: it can do nothing, but a
                // startForegroundService start must still be answered with startForeground.
                log::warn!("start command without a working service; stopping");
                if foreground_start {
                    let _ = rt::with_env(|env| {
                        let n = placeholder_notification(env)?;
                        start_foreground_raw(env, service, PLAYBACK_NOTIFICATION_CODE, &n);
                        stop_foreground_raw(env, service);
                        Ok(())
                    });
                }
                jx::try_java(env, "stopSelf", |env| {
                    env.call_method(service, "stopSelf", "()V", &[])?;
                    Ok(())
                });
            }
        }
        // Not sticky: restarting without the activity would just fail to go foreground again.
        Some(2 /* START_NOT_STICKY */)
    }

    fn on_bind(&self, env: &mut JNIEnv, _service: &JObject, intent: &JObject) {
        if let Some(s) = current() {
            s.handle_start(env, intent, Start::Bind);
        }
    }

    fn on_get_root<'l>(&self, env: &mut JNIEnv<'l>, _service: &JObject<'l>, pkg: &str, _uid: i32, _hints: &JObject<'l>) -> JResult<JObject<'l>> {
        log::debug!("browser: root requested by {pkg}");
        browser::root(env)
    }

    fn on_load_children(&self, env: &mut JNIEnv, service: &JObject, parent_id: &str, result: &JObject) -> bool {
        match current() {
            Some(s) => s.browser.load_children(env, service, parent_id, result),
            None => false,
        }
    }

    fn on_load_item(&self, env: &mut JNIEnv, _service: &JObject, item_id: &str, result: &JObject) -> bool {
        match current() {
            Some(s) => s.browser.load_item(env, item_id, result),
            None => false,
        }
    }

}

impl Service {
    fn create(env: &mut JNIEnv, obj: &JObject, rt: &AppRuntime) -> JResult<Service> {
        let session = Session::new(env, rt)?;
        env.call_method(obj, "setSessionToken", "(Landroid/media/session/MediaSession$Token;)V", &[JValue::Object(session.token())])?;
        let name = rt.resolve(&coverture_core::text::Text::res("lbl_indexer"));
        jx::ensure_channel(env, &indexer_channel_id(), &name, 2, true).log_err(env, "creating the indexer channel");
        let headset_initialized = Arc::new(AtomicBool::new(false));
        let receiver = system_receiver(env, rt, headset_initialized).log_err(env, "registering the playback receiver");
        let lockscreen = lockscreen::Trigger::attach(env, rt).log_err(env, "attaching the lockscreen trigger");
        Ok(Service {
            obj: env.new_global_ref(obj)?,
            rt: rt.clone(),
            session,
            browser: browser::Browser::new(rt),
            _receiver: receiver,
            lockscreen,
            sub: RefCell::new(None),
            is_foreground: Cell::new(false),
        })
    }

    /// Subscribes to the runtime and publishes the current state.
    fn attach(self: &Rc<Self>) {
        let sub = self.rt.subscribe(|e| {
            let changes: &'static [SessionChange] = match e {
                AppEvent::Playback(e) => match e {
                    PlaybackEvent::IndexMoved { .. } => &[SessionChange::Metadata, SessionChange::State],
                    PlaybackEvent::QueueChanged { change, .. } => match change.kind {
                        playback::QueueChangeType::Mapping => &[SessionChange::Queue],
                        playback::QueueChangeType::Index => &[SessionChange::Queue, SessionChange::State],
                        playback::QueueChangeType::Song => &[SessionChange::Queue, SessionChange::Metadata],
                    },
                    PlaybackEvent::QueueReordered { .. } => &[SessionChange::Queue, SessionChange::State, SessionChange::Actions],
                    PlaybackEvent::NewPlayback { .. } => &[SessionChange::Metadata, SessionChange::Queue, SessionChange::State],
                    PlaybackEvent::ProgressionChanged(_) => &[SessionChange::Progression],
                    PlaybackEvent::RepeatModeChanged(_) => &[SessionChange::Actions],
                    PlaybackEvent::SessionEnded => &[SessionChange::SessionEnded],
                    _ => &[],
                },
                AppEvent::Setting { change: SettingChange::ImageSettings, .. } => &[SessionChange::Metadata],
                AppEvent::Music(MusicEvent::LibraryChanged(_)) => &[SessionChange::Library],
                _ => &[],
            };
            if changes.is_empty() {
                return;
            }
            post_to_main(move || {
                if let Some(s) = current() {
                    let _ = rt::with_env(|env| {
                        s.apply(env, changes);
                        Ok(())
                    });
                }
            });
        });
        *self.sub.borrow_mut() = Some(sub);
        let _ = rt::with_env(|env| {
            self.session.sync_all(env);
            Ok(())
        });
        if !self.session.is_busy() {
            self.update_foreground(Change::MediaSession);
        }
        widgets::request_update();
    }

    fn apply(&self, env: &mut JNIEnv, changes: &[SessionChange]) {
        let mut post = false;
        for c in changes {
            match c {
                SessionChange::Metadata => {
                    self.session.update_metadata(env);
                    post |= !self.session.is_busy();
                }
                SessionChange::Queue => self.session.update_queue(env),
                SessionChange::State => self.session.update_state(env),
                SessionChange::Actions => {
                    self.session.update_state(env);
                    self.session.update_actions();
                    post |= !self.session.is_busy();
                }
                SessionChange::Progression => {
                    self.session.update_state(env);
                    self.session.update_actions();
                    post |= !self.session.is_busy();
                }
                SessionChange::SessionEnded => {
                    self.session.update_state(env);
                    self.update_foreground(Change::MediaSession);
                }
                SessionChange::Library => self.browser.invalidate(env, self.obj.as_obj()),
            }
        }
        if post {
            self.update_foreground(Change::MediaSession);
        }
    }

    /// `AuxioService.onHandleForeground` → `MusicServiceFragment.start` +
    /// `PlaybackServiceFragment.start(intent)`.
    fn handle_start(&self, env: &mut JNIEnv, intent: &JObject, start: Start) {
        let from_start_command = matches!(start, Start::Command { .. });
        self.rt.start();
        let start_id = jx::int_extra(env, intent, &key_start_id(), -1).unwrap_or(-1);
        let reason = match start_id {
            START_ID_ACTIVITY => StartReason::Activity,
            START_ID_TASKER => StartReason::Tasker,
            START_ID_MEDIA_BUTTON => StartReason::MediaButton { handled: self.try_media_button(env, intent) },
            _ => {
                log::debug!("handling a non-native start");
                StartReason::Other { media_button_handled: !intent.is_null() && self.try_media_button(env, intent) }
            }
        };
        self.rt.start_playback_service(reason);
        if from_start_command && matches!(start_id, START_ID_TASKER | START_ID_MEDIA_BUTTON) {
            // Started with startForegroundService: go foreground right away (playback is about
            // to be restored and started), or Android kills the app.
            self.force_foreground(env);
        } else if from_start_command {
            self.update_foreground(Change::MediaSession);
        }
        if matches!(start, Start::Command { foreground: true }) && !self.is_foreground.get() {
            // Nothing to show (the session ended in the meantime and nothing is indexing), but
            // startForegroundService still demands a startForeground: do it with a placeholder,
            // then let update_foreground settle the real state (here: drop it again).
            log::debug!("answering a foreground start with a placeholder notification");
            let _ = rt::with_env(|env| {
                let n = placeholder_notification(env)?;
                self.start_foreground(env, PLAYBACK_NOTIFICATION_CODE, &n, false);
                Ok(())
            });
            self.update_foreground(Change::MediaSession);
        }
    }

    /// `MediaButtonReceiver.handleIntent(mediaSession, intent)`.
    fn try_media_button(&self, env: &mut JNIEnv, intent: &JObject) -> bool {
        jx::try_java(env, "handling a media button intent", |env| {
            if jx::action(env, intent)?.as_deref() != Some("android.intent.action.MEDIA_BUTTON") {
                return Ok(false);
            }
            let k = jx::js(env, "android.intent.extra.KEY_EVENT")?;
            let ke = env.call_method(intent, "getParcelableExtra", "(Ljava/lang/String;)Landroid/os/Parcelable;", &[JValue::Object(&k)])?.l()?;
            if ke.is_null() {
                return Ok(false);
            }
            let ctx = rt::context()?;
            let controller = env.new_object(
                "android/media/session/MediaController",
                "(Landroid/content/Context;Landroid/media/session/MediaSession$Token;)V",
                &[JValue::Object(ctx), JValue::Object(self.session.token())],
            )?;
            env.call_method(&controller, "dispatchMediaButtonEvent", "(Landroid/view/KeyEvent;)Z", &[JValue::Object(&ke)])?;
            Ok(true)
        })
        .unwrap_or(false)
    }

    /// Goes foreground right away for a Tasker / media button start (playback is about to be
    /// restored), with the session's notification or, failing that, a placeholder.
    fn force_foreground(&self, env: &mut JNIEnv) {
        // Only a live session counts as "foreground" for `is_foreground()` (what the Tasker
        // runner waits for, like the original's `AuxioService.isForeground`); until the restore
        // starts the session, this is just answering startForegroundService.
        let real = self.rt.playback().session_ongoing();
        env.with_local_frame(16, |env| -> JResult<()> {
            let n = self.playback_notification(env)?;
            self.start_foreground(env, PLAYBACK_NOTIFICATION_CODE, &n, real);
            Ok(())
        })
        .log_err(env, "going foreground");
    }

    /// The playback notification, or a placeholder if building it failed (a foreground
    /// notification is mandatory once foreground was promised).
    fn playback_notification<'l>(&self, env: &mut JNIEnv<'l>) -> JResult<JObject<'l>> {
        match self.session.notification(env) {
            Ok(n) => Ok(n),
            Err(e) => {
                rt::log_error(env, "building the playback notification", &e);
                placeholder_notification(env)
            }
        }
    }

    /// `startForeground(code, notification)`. `real`: whether this shows actual content (and
    /// so counts for [`is_foreground`]). Returns whether the service is now foreground.
    fn start_foreground(&self, env: &mut JNIEnv, code: i32, notification: &JObject, real: bool) -> bool {
        let ok = start_foreground_raw(env, self.obj.as_obj(), code, notification);
        if ok {
            self.is_foreground.set(true);
            if real {
                IS_FOREGROUND.store(true, Ordering::SeqCst);
            }
        } else if real {
            // Not allowed to go foreground (background start restrictions): at least show it.
            // The foreground state stays what it was (not foreground, unless it already was).
            jx::try_java(env, "notify", |env| {
                let nm = jx::notification_manager(env)?;
                env.call_method(&nm, "notify", "(ILandroid/app/Notification;)V", &[JValue::Int(code), JValue::Object(notification)])?;
                Ok(())
            });
        }
        ok
    }

    fn stop_foreground(&self) {
        let _ = rt::with_env(|env| {
            stop_foreground_raw(env, self.obj.as_obj());
            Ok(())
        });
        self.is_foreground.set(false);
        IS_FOREGROUND.store(false, Ordering::SeqCst);
    }

    /// `AuxioService.updateForeground`.
    pub fn update_foreground(&self, change: Change) {
        if self.rt.playback().session_ongoing() {
            if change == Change::MediaSession {
                let _ = rt::with_env(|env| {
                    let n = self.playback_notification(env)?;
                    self.start_foreground(env, PLAYBACK_NOTIFICATION_CODE, &n, true);
                    Ok(())
                });
            }
            // Nothing music-related is shown while playing (indexing can happen anytime), and
            // the foreground state stays whatever the playback notification achieved.
            return;
        }
        let indexer = INDEXER.lock().unwrap().clone();
        match indexer {
            Some(n) => {
                let shown = rt::with_env(|env| {
                    let n = indexer_notification(env, &self.rt, &n)?;
                    Ok(self.start_foreground(env, INDEXER_NOTIFICATION_CODE, &n, true))
                });
                if shown.is_err() && self.is_foreground.get() {
                    // Can't show what's going on; don't keep a stale playback notification.
                    self.stop_foreground();
                }
            }
            None => self.stop_foreground(),
        }
    }

    fn release(&self, env: &mut JNIEnv) {
        *self.sub.borrow_mut() = None;
        if let Some(l) = &self.lockscreen {
            l.release(env);
        }
        self.session.release(env);
        // `WidgetComponent.release` → `WidgetProvider.reset`: the widget's buttons only work
        // while this service (and its receiver) exists.
        widgets::release(env);
    }
}

/// How the service was reached.
#[derive(Clone, Copy, Debug)]
enum Start {
    /// `onBind`.
    Bind,
    /// `onStartCommand`; `foreground`: started with `startForegroundService`.
    Command { foreground: bool },
}

/// `service.startForeground(code, notification)`; whether it worked.
fn start_foreground_raw(env: &mut JNIEnv, service: &JObject, code: i32, notification: &JObject) -> bool {
    jx::try_java(env, "startForeground", |env| {
        env.call_method(service, "startForeground", "(ILandroid/app/Notification;)V", &[JValue::Int(code), JValue::Object(notification)])?;
        Ok(())
    })
    .is_some()
}

/// `service.stopForeground(true)` (`STOP_FOREGROUND_REMOVE`).
fn stop_foreground_raw(env: &mut JNIEnv, service: &JObject) {
    jx::try_java(env, "stopForeground", |env| {
        env.call_method(service, "stopForeground", "(Z)V", &[JValue::Bool(1)])?;
        Ok(())
    });
}

/// A minimal notification on the playback channel, for when `startForeground` is owed but there
/// is nothing (or nothing buildable) to show.
fn placeholder_notification<'l>(env: &mut JNIEnv<'l>) -> JResult<JObject<'l>> {
    // The channel may not exist yet if the session failed to initialize.
    let name = super::existing_runtime()
        .map(|rt| rt.resolve(&coverture_core::text::Text::res("lbl_playback")))
        .unwrap_or_else(|| "Playback".into());
    let channel = super::session::playback_channel_id();
    jx::ensure_channel(env, &channel, &name, 2, true)?;
    let b = jx::notification_builder(env, &channel)?;
    let icon = res::drawable(env, "ic_auxio_24");
    jx::nb(env, &b, "setSmallIcon", "I", &[JValue::Int(icon)])?;
    jx::nb(env, &b, "setShowWhen", "Z", &[JValue::Bool(0)])?;
    jx::nb(env, &b, "setOnlyAlertOnce", "Z", &[JValue::Bool(1)])?;
    if rt::sdk_int() < 26 {
        jx::nb(env, &b, "setPriority", "I", &[JValue::Int(-1)])?;
    }
    let main = jx::main_pending_intent(env)?;
    jx::nb(env, &b, "setContentIntent", "Landroid/app/PendingIntent;", &[JValue::Object(&main)])?;
    env.call_method(&b, "build", "()Landroid/app/Notification;", &[])?.l()
}

#[derive(Clone, Copy, Debug)]
enum SessionChange {
    Metadata,
    Queue,
    State,
    Actions,
    Progression,
    SessionEnded,
    Library,
}

/// `SystemPlaybackReceiver`.
fn system_receiver(env: &mut JNIEnv, rt: &AppRuntime, headset_initialized: Arc<AtomicBool>) -> JResult<Receiver> {
    let widget_update = action_widget_update();
    let filter: Vec<String> = vec![
        "android.intent.action.HEADSET_PLUG".into(),
        "android.media.AUDIO_BECOMING_NOISY".into(),
        actions::PLAY_PAUSE.into(),
        actions::INC_REPEAT_MODE.into(),
        actions::INVERT_SHUFFLE.into(),
        actions::SKIP_PREV.into(),
        actions::SKIP_NEXT.into(),
        actions::EXIT.into(),
        widget_update.clone(),
    ];
    let refs: Vec<&str> = filter.iter().map(String::as_str).collect();
    let rt = rt.clone();
    Receiver::register(env, &refs, true, move |env, _ctx, intent| {
        let Ok(action) = crate::callbacks::intent_action(env, intent) else { return };
        let pm = rt.playback();
        match action.as_str() {
            // ACTION_HEADSET_PLUG only works with wired headsets; the original deliberately
            // did not use the Bluetooth broadcasts (they need extra permissions).
            "android.intent.action.HEADSET_PLUG" => {
                match jx::int_extra(env, intent, "state", -1).unwrap_or(-1) {
                    0 => {
                        if pm.current_song().is_some() {
                            log::debug!("device disconnected, pausing");
                            pm.set_playing(false);
                        }
                    }
                    1 => {
                        // The sticky broadcast delivered on registration must not start playback.
                        if rt.settings().playback().headset_autoplay && pm.current_song().is_some() && headset_initialized.load(Ordering::SeqCst) {
                            log::debug!("device connected, resuming");
                            pm.set_playing(true);
                        }
                    }
                    _ => {}
                }
                headset_initialized.store(true, Ordering::SeqCst);
            }
            "android.media.AUDIO_BECOMING_NOISY" => {
                if pm.current_song().is_some() {
                    log::debug!("headset noise event, pausing");
                    pm.set_playing(false);
                }
            }
            a if a == widget_update => widgets::update_now(env),
            a => {
                auto::handle_action(&rt, a);
            }
        }
    })
}

/// `IndexerNotifications`: the music loading / observing notification.
fn indexer_notification<'l>(env: &mut JNIEnv<'l>, rt: &AppRuntime, n: &IndexerNotification) -> JResult<JObject<'l>> {
    let b = jx::notification_builder(env, &indexer_channel_id())?;
    let icon = res::drawable(env, "ic_indexer_24");
    jx::nb(env, &b, "setSmallIcon", "I", &[JValue::Int(icon)])?;
    jx::nb(env, &b, "setShowWhen", "Z", &[JValue::Bool(0)])?;
    jx::nb_silent(env, &b)?;
    if rt::sdk_int() < 26 {
        jx::nb(env, &b, "setPriority", "I", &[JValue::Int(-1)])?;
    }
    let main = jx::main_pending_intent(env)?;
    jx::nb(env, &b, "setContentIntent", "Landroid/app/PendingIntent;", &[JValue::Object(&main)])?;
    jx::nb(env, &b, "setVisibility", "I", &[JValue::Int(1)])?;
    let (category, title, content, progress) = match n {
        IndexerNotification::Indexing { title, content, progress } => ("progress", title, content, Some(*progress)),
        IndexerNotification::Observing { title, content } => ("service", title, content, None),
    };
    let c = jx::js(env, category)?;
    jx::nb(env, &b, "setCategory", "Ljava/lang/String;", &[JValue::Object(&c)])?;
    jx::nb_text(env, &b, "setContentTitle", &rt.resolve(title))?;
    let text = rt.resolve(content);
    jx::nb_text(env, &b, "setContentText", &text)?;
    match progress {
        // setProgress(max = loaded, progress = explored), argument order as in the original.
        Some(Some((loaded, explored))) => {
            jx::nb(env, &b, "setProgress", "IIZ", &[JValue::Int(loaded as i32), JValue::Int(explored as i32), JValue::Bool(0)])?;
        }
        Some(None) => {
            jx::nb(env, &b, "setProgress", "IIZ", &[JValue::Int(0), JValue::Int(0), JValue::Bool(1)])?;
        }
        None => {}
    }
    env.call_method(&b, "build", "()Landroid/app/Notification;", &[])?.l()
}
