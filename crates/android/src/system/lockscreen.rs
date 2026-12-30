//! The lockscreen player (`LockscreenTrigger`, `LockscreenActivity`'s window and closing rules).
//! The player UI itself comes from the app crate ([`super::UiHost::lockscreen_activity`]).

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use coverture_core::image::{CoverImage, ImageStyle};
use coverture_core::runtime::{AppEvent, AppRuntime};
use coverture_core::util::Subscription;
use coverture_core::vm::lockscreen::{LOCKSCREEN_NOTIFICATION_CODE, LockscreenAction, LockscreenModel, NOTIFICATION_TIMEOUT_MS};
use coverture_core::vm::playback::NowPlaying;
use jni::JNIEnv;
use jni::objects::{GlobalRef, JObject, JValue};
use playback::PlaybackEvent;

use crate::callbacks::Receiver;
use crate::components::{Activity, ActivityHooks};
use crate::main_thread::post_to_main;
use crate::rt::{self, JResult, LogErr};

use super::{bitmap, jx, res};

fn channel_id() -> String {
    format!("{}.channel.LOCKSCREEN", jx::package())
}

/// `LockscreenTrigger.canShowFullScreen`. Any thread.
pub fn can_show_full_screen() -> bool {
    rt::with_env(|env| {
        if rt::sdk_int() >= 33 && !jx::has_permission(env, "android.permission.POST_NOTIFICATIONS") {
            return Ok(false);
        }
        if rt::sdk_int() >= 34 {
            let nm = jx::notification_manager(env)?;
            return env.call_method(&nm, "canUseFullScreenIntent", "()Z", &[])?.z();
        }
        Ok(true)
    })
    .unwrap_or(false)
}

/// `KeyguardManager.isKeyguardLocked`. Any thread.
pub fn is_keyguard_locked() -> bool {
    rt::with_env(|env| {
        let km = rt::system_service(env, "keyguard")?;
        env.call_method(&km, "isKeyguardLocked", "()Z", &[])?.z()
    })
    .unwrap_or(false)
}

/// The `LockscreenActivity` launch intent (`NEW_TASK`, immutable, update current).
fn launch_intent<'l>(env: &mut JNIEnv<'l>) -> JResult<JObject<'l>> {
    let i = jx::component_intent(env, jx::LOCKSCREEN_ACTIVITY, None)?;
    jx::add_flags(env, &i, jx::FLAG_ACTIVITY_NEW_TASK)?;
    jx::activity_pending_intent(env, &i, jx::REQUEST_CODE, jx::FLAG_IMMUTABLE | jx::FLAG_UPDATE_CURRENT)
}

fn ensure_channel(env: &mut JNIEnv) {
    let name = super::runtime()
        .map(|rt| rt.resolve(&coverture_core::text::Text::res(coverture_core::vm::lockscreen::CHANNEL_NAME)))
        .unwrap_or_else(|| "Lock screen player".into());
    // High importance is required for full-screen intents. No sound, vibration or badge.
    jx::ensure_channel(env, &channel_id(), &name, 4, true).log_err(env, "creating the lockscreen channel");
}

/// `PowerManager.isInteractive()` (API 20+); `true` if it cannot be read.
fn is_interactive(env: &mut JNIEnv) -> bool {
    jx::try_java(env, "reading the interactive state", |env| {
        let pm = rt::system_service(env, "power")?;
        env.call_method(&pm, "isInteractive", "()Z", &[])?.z()
    })
    .unwrap_or(true)
}

/// [`coverture_core::Platform::show_lockscreen_player`]: posts the full-screen-intent
/// notification that opens `LockscreenActivity` over the keyguard.
pub fn post_launch_notification(title: &str) {
    let title = title.to_owned();
    let _ = rt::with_env(|env| {
        log::debug!("screen on while locked, opening the lockscreen player");
        ensure_channel(env);
        let b = jx::notification_builder(env, &channel_id())?;
        let icon = res::drawable(env, "ic_auxio_24");
        jx::nb(env, &b, "setSmallIcon", "I", &[JValue::Int(icon)])?;
        jx::nb_text(env, &b, "setContentTitle", &title)?;
        let cat = jx::js(env, "transport")?;
        jx::nb(env, &b, "setCategory", "Ljava/lang/String;", &[JValue::Object(&cat)])?;
        jx::nb(env, &b, "setPriority", "I", &[JValue::Int(1)])?;
        jx::nb(env, &b, "setVisibility", "I", &[JValue::Int(1)])?;
        let launch = launch_intent(env)?;
        jx::nb(env, &b, "setFullScreenIntent", "Landroid/app/PendingIntent;Z", &[JValue::Object(&launch), JValue::Bool(1)])?;
        jx::nb(env, &b, "setContentIntent", "Landroid/app/PendingIntent;", &[JValue::Object(&launch)])?;
        jx::nb(env, &b, "setAutoCancel", "Z", &[JValue::Bool(1)])?;
        jx::nb(env, &b, "setOnlyAlertOnce", "Z", &[JValue::Bool(1)])?;
        if rt::sdk_int() >= 26 {
            jx::nb(env, &b, "setTimeoutAfter", "J", &[JValue::Long(NOTIFICATION_TIMEOUT_MS as i64)])?;
        }
        if rt::sdk_int() < 26 {
            // Pre-O: no channel, so silence the notification itself.
            jx::nb(env, &b, "setSound", "Landroid/net/Uri;", &[JValue::Object(&JObject::null())])?;
        }
        let n = env.call_method(&b, "build", "()Landroid/app/Notification;", &[])?.l()?;
        let nm = jx::notification_manager(env)?;
        env.call_method(&nm, "notify", "(ILandroid/app/Notification;)V", &[JValue::Int(LOCKSCREEN_NOTIFICATION_CODE), JValue::Object(&n)])?;
        Ok(())
    });
}

fn cancel_launch_notification(env: &mut JNIEnv) {
    jx::try_java(env, "cancelling the lockscreen notification", |env| {
        let nm = jx::notification_manager(env)?;
        env.call_method(&nm, "cancel", "(I)V", &[JValue::Int(LOCKSCREEN_NOTIFICATION_CODE)])?;
        Ok(())
    });
}

/// `LockscreenTrigger`: shows the player when the screen turns on while locked and playing.
pub struct Trigger {
    _receiver: Receiver,
}

impl Trigger {
    pub fn attach(env: &mut JNIEnv, rt: &AppRuntime) -> JResult<Trigger> {
        let rt = rt.clone();
        let receiver = Receiver::register(env, &["android.intent.action.SCREEN_ON"], false, move |env, _ctx, _intent| {
            // The first screen-off after boot is announced as SCREEN_ON then SCREEN_OFF (the
            // power Notifier's broadcast state starts out unknown and always opens with a
            // wake-up). Posting on that one would open the player behind a dark screen and then
            // post again at the real wake, leaving a stray heads-up. Only act while awake.
            if !is_interactive(env) {
                log::debug!("SCREEN_ON while not interactive (first sleep after boot); ignored");
                return;
            }
            coverture_core::vm::lockscreen::on_screen_on(&rt);
        })?;
        ensure_channel(env);
        Ok(Trigger { _receiver: receiver })
    }

    pub fn release(&self, env: &mut JNIEnv) {
        cancel_launch_notification(env);
    }
}

// ---------------------------------------------------------------------------------------------
// The activity
// ---------------------------------------------------------------------------------------------

/// The cover art of the lockscreen player.
pub struct LockscreenArt {
    /// The cover, about [`Lockscreen::COVER_SIZE_PX`] on its longest side.
    pub cover: Arc<CoverImage>,
    /// The blurred backdrop (a small, blurred copy; stretch it to fill the screen).
    pub backdrop: CoverImage,
}

impl LockscreenArt {
    pub fn cover_image(&self) -> coverture_ui::Image {
        bitmap::ui_image(&self.cover)
    }
    pub fn backdrop_image(&self) -> coverture_ui::Image {
        bitmap::ui_image(&self.backdrop)
    }
}

/// What the lockscreen player UI can ask of the system layer. Cheap to clone; main thread.
#[derive(Clone)]
pub struct Lockscreen {
    activity_id: i64,
    model: Rc<LockscreenModel>,
    rt: AppRuntime,
}

/// Receives a requested lockscreen artwork (`None` when the song has none).
type ArtCallback = Box<dyn FnOnce(Option<LockscreenArt>)>;

thread_local! {
    static ART_CALLBACKS: RefCell<HashMap<u64, ArtCallback>> = RefCell::new(HashMap::new());
    static NEXT_ART: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

impl Lockscreen {
    /// The original's cover request size.
    pub const COVER_SIZE_PX: u32 = 1200;
    /// The minimum upward fling (dp) that asks to unlock.
    pub const SWIPE_MIN_DP: f32 = 80.0;

    /// `requestUnlock`: shows the system's unlock prompt (API 26+); closes the player if the
    /// device isn't locked (or on older versions).
    pub fn request_unlock(&self) {
        let Some(activity) = Activity::by_id(self.activity_id) else { return };
        let _ = rt::with_env(|env| {
            request_unlock(env, &activity, &self.model);
            Ok(())
        });
    }

    /// The cover's content description (`desc_album_cover`), resolved.
    pub fn cover_description(&self) -> Option<String> {
        self.model.cover_description().map(|t| self.rt.resolve(&t))
    }

    /// Loads the current song's cover and blurred backdrop in the background; `done` runs on the
    /// main thread (`None`: no cover — show `ic_song_48` and no backdrop).
    pub fn load_art(&self, done: impl FnOnce(Option<LockscreenArt>) + 'static) {
        let request = self.rt.playback().current_song().and_then(|s| NowPlaying::of(&s).cover);
        let id = NEXT_ART.with(|n| {
            let v = n.get();
            n.set(v + 1);
            v
        });
        ART_CALLBACKS.with(|c| c.borrow_mut().insert(id, Box::new(done)));
        let finish = move |art: Option<LockscreenArt>| {
            post_to_main(move || {
                if let Some(cb) = ART_CALLBACKS.with(|c| c.borrow_mut().remove(&id)) {
                    cb(art);
                }
            })
        };
        let Some(request) = request else {
            finish(None);
            return;
        };
        self.rt.images().load_async(request, Self::COVER_SIZE_PX, ImageStyle::default(), move |img| {
            let art = img.map(|cover| {
                let backdrop = bitmap::backdrop_image(&cover);
                LockscreenArt { cover, backdrop }
            });
            finish(art);
        });
    }
}

fn request_unlock(env: &mut JNIEnv, activity: &Activity, model: &LockscreenModel) {
    match model.request_unlock() {
        LockscreenAction::RequestUnlock if rt::sdk_int() >= 26 => {
            jx::try_java(env, "requestDismissKeyguard", |env| {
                let km = rt::system_service(env, "keyguard")?;
                env.call_method(
                    &km,
                    "requestDismissKeyguard",
                    "(Landroid/app/Activity;Landroid/app/KeyguardManager$KeyguardDismissCallback;)V",
                    &[JValue::Object(activity.obj()), JValue::Object(&JObject::null())],
                )?;
                Ok(())
            });
        }
        _ => {
            activity.finish(env).log_err(env, "finishing the lockscreen player");
        }
    }
}

/// Wraps the UI's lockscreen hooks with the window and closing rules.
pub(super) struct LockscreenHooks {
    inner: Rc<dyn ActivityHooks>,
    model: Rc<LockscreenModel>,
    unlock_receiver: RefCell<Option<Receiver>>,
    sub: RefCell<Option<Subscription>>,
    _activity: GlobalRef,
}

pub(super) fn hooks(env: &mut JNIEnv, activity: &Activity, rt: &AppRuntime, ui: &dyn super::UiHost) -> Rc<dyn ActivityHooks> {
    let model = Rc::new(LockscreenModel::new(rt));
    let lockscreen = Lockscreen { activity_id: activity.id(), model: model.clone(), rt: rt.clone() };
    let inner = ui.lockscreen_activity(env, activity, rt, lockscreen);
    Rc::new(LockscreenHooks {
        inner,
        model,
        unlock_receiver: RefCell::new(None),
        sub: RefCell::new(None),
        _activity: activity.global().clone(),
    })
}

fn finish_if_unlocked(env: &mut JNIEnv, activity: &Activity) {
    if !is_keyguard_locked() {
        log::debug!("device unlocked, closing the lockscreen player");
        activity.finish(env).log_err(env, "finishing the lockscreen player");
    }
}

fn setup_window(env: &mut JNIEnv, activity: &Activity) -> JResult<()> {
    let a = activity.obj();
    let window = env.call_method(a, "getWindow", "()Landroid/view/Window;", &[])?.l()?;
    env.call_method(&window, "setWindowAnimations", "(I)V", &[JValue::Int(0)])?;
    if rt::sdk_int() >= 34 {
        for kind in [0 /* OVERRIDE_TRANSITION_OPEN */, 1 /* OVERRIDE_TRANSITION_CLOSE */] {
            env.call_method(a, "overrideActivityTransition", "(III)V", &[JValue::Int(kind), JValue::Int(0), JValue::Int(0)])?;
        }
    } else {
        env.call_method(a, "overridePendingTransition", "(II)V", &[JValue::Int(0), JValue::Int(0)])?;
    }
    if rt::sdk_int() >= 27 {
        env.call_method(a, "setShowWhenLocked", "(Z)V", &[JValue::Bool(1)])?;
    } else {
        // WindowManager.LayoutParams.FLAG_SHOW_WHEN_LOCKED
        env.call_method(&window, "addFlags", "(I)V", &[JValue::Int(0x0008_0000)])?;
    }
    Ok(())
}

impl ActivityHooks for LockscreenHooks {
    fn on_create(&self, env: &mut JNIEnv, activity: &Activity, saved: &JObject) {
        jx::try_java(env, "setting up the lockscreen window", |env| setup_window(env, activity));
        self.inner.on_create(env, activity, saved);
        // Close once the device is unlocked (see also on_window_focus_changed). Note that
        // KeyguardManager.addKeyguardLockedStateListener needs a system-only permission.
        let id = activity.id();
        match Receiver::register(env, &["android.intent.action.USER_PRESENT"], true, move |env, _ctx, _intent| {
            if let Some(a) = Activity::by_id(id) {
                log::debug!("device unlocked, closing the lockscreen player");
                a.finish(env).log_err(env, "finishing the lockscreen player");
            }
        }) {
            Ok(r) => *self.unlock_receiver.borrow_mut() = Some(r),
            Err(e) => rt::log_error(env, "registering the unlock receiver", &e),
        }
        // Playback session ended: nothing to show.
        if let Some(rt) = super::existing_runtime() {
            let check = rt.clone();
            let sub = rt.subscribe(move |e| {
                if matches!(e, AppEvent::Playback(PlaybackEvent::SessionEnded)) || check.playback().current_song().is_none() {
                    post_to_main(move || {
                        if let Some(a) = Activity::by_id(id) {
                            log::debug!("no song, closing the lockscreen player");
                            let _ = rt::with_env(|env| a.finish(env));
                        }
                    });
                }
            });
            *self.sub.borrow_mut() = Some(sub);
            if rt.playback().current_song().is_none() {
                activity.finish(env).log_err(env, "finishing the lockscreen player");
            }
        }
        cancel_launch_notification(env);
    }
    fn on_start(&self, env: &mut JNIEnv, activity: &Activity) {
        self.inner.on_start(env, activity);
    }
    fn on_resume(&self, env: &mut JNIEnv, activity: &Activity) {
        self.inner.on_resume(env, activity);
    }
    fn on_pause(&self, env: &mut JNIEnv, activity: &Activity) {
        self.inner.on_pause(env, activity);
    }
    fn on_stop(&self, env: &mut JNIEnv, activity: &Activity) {
        self.inner.on_stop(env, activity);
        // Gone from the screen while unlocked: nothing left to cover.
        finish_if_unlocked(env, activity);
    }
    fn on_destroy(&self, env: &mut JNIEnv, activity: &Activity) {
        *self.sub.borrow_mut() = None;
        // Unregistered on drop.
        self.unlock_receiver.borrow_mut().take();
        self.inner.on_destroy(env, activity);
    }
    fn on_new_intent(&self, env: &mut JNIEnv, activity: &Activity, intent: &JObject) {
        cancel_launch_notification(env);
        self.inner.on_new_intent(env, activity, intent);
    }
    fn on_activity_result(&self, env: &mut JNIEnv, activity: &Activity, code: i32, result: i32, data: &JObject) {
        self.inner.on_activity_result(env, activity, code, result, data);
    }
    fn on_request_permissions_result(&self, env: &mut JNIEnv, activity: &Activity, code: i32, perms: &[String], grants: &[i32]) {
        self.inner.on_request_permissions_result(env, activity, code, perms, grants);
    }
    fn on_configuration_changed(&self, env: &mut JNIEnv, activity: &Activity, config: &JObject) {
        self.inner.on_configuration_changed(env, activity, config);
    }
    fn on_window_focus_changed(&self, env: &mut JNIEnv, activity: &Activity, has_focus: bool) {
        self.inner.on_window_focus_changed(env, activity, has_focus);
        // Unlocking (e.g. by fingerprint) while this is on screen shifts window focus.
        finish_if_unlocked(env, activity);
    }
    fn on_save_instance_state(&self, env: &mut JNIEnv, activity: &Activity, out: &JObject) {
        self.inner.on_save_instance_state(env, activity, out);
    }
    fn on_user_leave_hint(&self, env: &mut JNIEnv, activity: &Activity) {
        self.inner.on_user_leave_hint(env, activity);
        // The home gesture can't be intercepted; go straight to the unlock prompt.
        log::debug!("home gesture over the lockscreen player, requesting the unlock prompt");
        request_unlock(env, activity, &self.model);
    }
    fn on_back_pressed(&self, env: &mut JNIEnv, activity: &Activity) -> bool {
        if !self.inner.on_back_pressed(env, activity) {
            request_unlock(env, activity, &self.model);
        }
        true
    }
}
