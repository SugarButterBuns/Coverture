//! Audio focus (ExoPlayer semantics), "becoming noisy", and external equalizer sessions.

use std::sync::{Arc, Mutex};

use jni::JNIEnv;
use jni::objects::{GlobalRef, JObject, JValue};

use crate::callbacks::{JavaProxy, Receiver};
use crate::rt::{self, JResult, main_thread::main_handler, with_env};

const AUDIOFOCUS_GAIN: i32 = 1;
const AUDIOFOCUS_LOSS: i32 = -1;
const AUDIOFOCUS_LOSS_TRANSIENT: i32 = -2;
const AUDIOFOCUS_LOSS_TRANSIENT_CAN_DUCK: i32 = -3;
const AUDIOFOCUS_REQUEST_GRANTED: i32 = 1;
const AUDIOFOCUS_REQUEST_DELAYED: i32 = 2;
const STREAM_MUSIC: i32 = 3;
/// Volume while ducked (ExoPlayer's `VOLUME_MULTIPLIER_DUCK`).
pub const DUCK_VOLUME: f32 = 0.2;

/// What [`AudioFocus`] controls. Called on the main thread.
pub trait FocusPlayer: Send + Sync {
    /// Whether playback is currently running (or about to).
    fn is_playing(&self) -> bool;
    /// Pause (`false`) or resume (`true`) because of a focus change.
    fn set_playing(&self, playing: bool);
    /// Focus volume multiplier: 1.0, or [`DUCK_VOLUME`] while ducked.
    fn set_focus_volume(&self, volume: f32);
}

#[derive(Default)]
struct State {
    has_focus: bool,
    /// Paused by a transient loss: resume on gain.
    resume_on_gain: bool,
    ducked: bool,
}

struct Inner {
    player: Arc<dyn FocusPlayer>,
    state: Mutex<State>,
    /// `AudioFocusRequest` (API 26+).
    request: Mutex<Option<GlobalRef>>,
    listener: Mutex<Option<JavaProxy>>,
}

/// Audio focus handling like ExoPlayer's `AudioFocusManager` with `handleAudioFocus = true`
/// and music attributes:
///
/// * [`request`](Self::request) when playback starts (GAIN, `USAGE_MEDIA`/`CONTENT_TYPE_MUSIC`);
///   focus is kept while paused.
/// * Permanent loss → pause and abandon focus (the user must press play again).
/// * Transient loss → pause; resume when focus returns.
/// * Duck → volume × 0.2 (on API 26+ the system usually ducks by itself instead).
/// * [`abandon`](Self::abandon) when playback is stopped for good.
#[derive(Clone)]
pub struct AudioFocus {
    inner: Arc<Inner>,
}

impl AudioFocus {
    pub fn new(player: Arc<dyn FocusPlayer>) -> Self {
        Self {
            inner: Arc::new(Inner {
                player,
                state: Mutex::new(State::default()),
                request: Mutex::new(None),
                listener: Mutex::new(None),
            }),
        }
    }

    /// Whether focus is currently held.
    pub fn has_focus(&self) -> bool {
        self.inner.state.lock().unwrap().has_focus
    }

    fn listener(&self, env: &mut JNIEnv) -> JResult<GlobalRef> {
        let mut l = self.inner.listener.lock().unwrap();
        if let Some(l) = l.as_ref() {
            return Ok(l.global().clone());
        }
        let weak = Arc::downgrade(&self.inner);
        let proxy = JavaProxy::new(env, &["android/media/AudioManager$OnAudioFocusChangeListener"], move |env, call| {
            if call.name == "onAudioFocusChange" {
                if let (Some(inner), Some(change)) = (weak.upgrade(), call.arg_i64(env, 0)?) {
                    AudioFocus { inner }.on_focus_change(change as i32);
                }
            }
            Ok(JObject::null())
        })?;
        let g = proxy.global().clone();
        *l = Some(proxy);
        Ok(g)
    }

    /// Requests focus (call when the user starts playback). Returns whether playback may start
    /// now; on `false` focus was denied (e.g. during a call) and the caller should stay paused.
    /// Any thread.
    pub fn request(&self) -> bool {
        if self.inner.state.lock().unwrap().has_focus {
            return true;
        }
        let result = with_env(|env| {
            let listener = self.listener(env)?;
            let am = rt::system_service(env, "audio")?;
            if rt::sdk_int() >= 26 {
                let request = {
                    let mut r = self.inner.request.lock().unwrap();
                    if r.is_none() {
                        *r = Some(build_request(env, listener.as_obj())?);
                    }
                    r.clone().unwrap()
                };
                env.call_method(&am, "requestAudioFocus", "(Landroid/media/AudioFocusRequest;)I", &[JValue::Object(request.as_obj())])?.i()
            } else {
                env.call_method(
                    &am,
                    "requestAudioFocus",
                    "(Landroid/media/AudioManager$OnAudioFocusChangeListener;II)I",
                    &[JValue::Object(listener.as_obj()), JValue::Int(STREAM_MUSIC), JValue::Int(AUDIOFOCUS_GAIN)],
                )?
                .i()
            }
        });
        let granted = match result {
            Ok(r) => r == AUDIOFOCUS_REQUEST_GRANTED || r == AUDIOFOCUS_REQUEST_DELAYED,
            Err(e) => {
                log::error!("requesting audio focus failed: {e}");
                true // Don't block playback on a framework error.
            }
        };
        let mut s = self.inner.state.lock().unwrap();
        s.has_focus = granted;
        s.resume_on_gain = false;
        log::debug!("audio focus request: granted={granted}");
        granted
    }

    /// The user paused: focus is kept, but a later gain will not auto-resume.
    pub fn on_user_pause(&self) {
        self.inner.state.lock().unwrap().resume_on_gain = false;
    }

    /// Gives up focus (playback stopped / service ending). Any thread.
    pub fn abandon(&self) {
        let was_ducked = {
            let mut s = self.inner.state.lock().unwrap();
            let ducked = s.ducked;
            *s = State::default();
            ducked
        };
        if was_ducked {
            self.inner.player.set_focus_volume(1.0);
        }
        let listener = self.inner.listener.lock().unwrap().as_ref().map(|l| l.global().clone());
        let request = self.inner.request.lock().unwrap().clone();
        let _ = with_env(|env| {
            let am = rt::system_service(env, "audio")?;
            if let Some(request) = request {
                env.call_method(&am, "abandonAudioFocusRequest", "(Landroid/media/AudioFocusRequest;)I", &[JValue::Object(request.as_obj())])?;
            } else if let Some(listener) = listener {
                env.call_method(
                    &am,
                    "abandonAudioFocus",
                    "(Landroid/media/AudioManager$OnAudioFocusChangeListener;)I",
                    &[JValue::Object(listener.as_obj())],
                )?;
            }
            Ok(())
        });
    }

    fn on_focus_change(&self, change: i32) {
        log::debug!("audio focus change: {change}");
        let player = &self.inner.player;
        match change {
            AUDIOFOCUS_GAIN => {
                let (resume, unduck) = {
                    let mut s = self.inner.state.lock().unwrap();
                    s.has_focus = true;
                    (std::mem::take(&mut s.resume_on_gain), std::mem::take(&mut s.ducked))
                };
                if unduck {
                    player.set_focus_volume(1.0);
                }
                if resume {
                    player.set_playing(true);
                }
            }
            AUDIOFOCUS_LOSS => {
                let playing = player.is_playing();
                if playing {
                    player.set_playing(false);
                }
                self.abandon();
            }
            AUDIOFOCUS_LOSS_TRANSIENT => {
                let playing = player.is_playing();
                {
                    let mut s = self.inner.state.lock().unwrap();
                    s.has_focus = false;
                    s.resume_on_gain |= playing;
                }
                if playing {
                    player.set_playing(false);
                }
            }
            AUDIOFOCUS_LOSS_TRANSIENT_CAN_DUCK => {
                self.inner.state.lock().unwrap().ducked = true;
                player.set_focus_volume(DUCK_VOLUME);
            }
            _ => {}
        }
    }
}

fn build_request(env: &mut JNIEnv, listener: &JObject) -> JResult<GlobalRef> {
    let attrs = media_attributes(env)?;
    let b = env.new_object("android/media/AudioFocusRequest$Builder", "(I)V", &[JValue::Int(AUDIOFOCUS_GAIN)])?;
    env.call_method(&b, "setAudioAttributes", "(Landroid/media/AudioAttributes;)Landroid/media/AudioFocusRequest$Builder;", &[JValue::Object(&attrs)])?;
    env.call_method(&b, "setWillPauseWhenDucked", "(Z)Landroid/media/AudioFocusRequest$Builder;", &[JValue::Bool(0)])?;
    env.call_method(
        &b,
        "setOnAudioFocusChangeListener",
        "(Landroid/media/AudioManager$OnAudioFocusChangeListener;Landroid/os/Handler;)Landroid/media/AudioFocusRequest$Builder;",
        &[JValue::Object(listener), JValue::Object(main_handler().as_obj())],
    )?;
    let r = env.call_method(&b, "build", "()Landroid/media/AudioFocusRequest;", &[])?.l()?;
    env.new_global_ref(r)
}

/// `AudioAttributes` with `USAGE_MEDIA` + `CONTENT_TYPE_MUSIC`.
pub fn media_attributes<'l>(env: &mut JNIEnv<'l>) -> JResult<JObject<'l>> {
    let b = env.new_object("android/media/AudioAttributes$Builder", "()V", &[])?;
    env.call_method(&b, "setUsage", "(I)Landroid/media/AudioAttributes$Builder;", &[JValue::Int(1)])?;
    env.call_method(&b, "setContentType", "(I)Landroid/media/AudioAttributes$Builder;", &[JValue::Int(2)])?;
    env.call_method(&b, "build", "()Landroid/media/AudioAttributes;", &[])?.l()
}

/// Listens for `AudioManager.ACTION_AUDIO_BECOMING_NOISY` (headphones unplugged, Bluetooth
/// disconnected); `f` runs on the main thread. Auxio pauses playback there. Unregistered on
/// drop.
pub fn on_becoming_noisy(f: impl Fn() + Send + Sync + 'static) -> JResult<Receiver> {
    with_env(|env| Receiver::register(env, &["android.media.AUDIO_BECOMING_NOISY"], false, move |_, _, _| f()))
}

/// Opens (`open = true`) or closes the audio effect control session for `session_id`
/// (`AudioEffect.ACTION_OPEN/CLOSE_AUDIO_EFFECT_CONTROL_SESSION`), so external equalizer apps
/// can attach to our output. Auxio opens it when playback starts and closes it when paused.
pub fn broadcast_audio_effect_session(open: bool, session_id: i32) -> JResult<()> {
    with_env(|env| {
        let action = if open {
            "android.media.action.OPEN_AUDIO_EFFECT_CONTROL_SESSION"
        } else {
            "android.media.action.CLOSE_AUDIO_EFFECT_CONTROL_SESSION"
        };
        let intent = effect_intent(env, action, session_id)?;
        let ctx = rt::context()?;
        env.call_method(ctx, "sendBroadcast", "(Landroid/content/Intent;)V", &[JValue::Object(&intent)])?;
        log::debug!("audio effect session {session_id} {}", if open { "opened" } else { "closed" });
        Ok(())
    })
}

/// An intent opening the system/third-party equalizer UI for `session_id`
/// (`AudioEffect.ACTION_DISPLAY_AUDIO_EFFECT_CONTROL_PANEL`; start it for a result).
pub fn equalizer_intent<'l>(env: &mut JNIEnv<'l>, session_id: i32) -> JResult<JObject<'l>> {
    effect_intent(env, "android.media.action.DISPLAY_AUDIO_EFFECT_CONTROL_PANEL", session_id)
}

fn effect_intent<'l>(env: &mut JNIEnv<'l>, action: &str, session_id: i32) -> JResult<JObject<'l>> {
    let a = env.new_string(action)?;
    let intent = env.new_object("android/content/Intent", "(Ljava/lang/String;)V", &[JValue::Object(&a)])?;
    let put_str = "(Ljava/lang/String;Ljava/lang/String;)Landroid/content/Intent;";
    let put_int = "(Ljava/lang/String;I)Landroid/content/Intent;";
    let k = env.new_string("android.media.extra.PACKAGE_NAME")?;
    let pkg = rt::package_name(env)?;
    let v = env.new_string(pkg)?;
    env.call_method(&intent, "putExtra", put_str, &[JValue::Object(&k), JValue::Object(&v)])?;
    let k = env.new_string("android.media.extra.AUDIO_SESSION")?;
    env.call_method(&intent, "putExtra", put_int, &[JValue::Object(&k), JValue::Int(session_id)])?;
    let k = env.new_string("android.media.extra.CONTENT_TYPE")?;
    env.call_method(&intent, "putExtra", put_int, &[JValue::Object(&k), JValue::Int(0 /* CONTENT_TYPE_MUSIC */)])?;
    Ok(intent)
}
