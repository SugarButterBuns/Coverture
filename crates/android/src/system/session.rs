//! The `MediaSession` and the playback notification (`MediaSessionHolder`,
//! `MediaSessionInterface`, `PlaybackNotification`).

use std::cell::{Cell, RefCell};
use std::sync::Arc;

use coverture_core::image::{CoverImage, ImageStyle};
use coverture_core::runtime::AppRuntime;
use coverture_core::vm::auto::{self, MediaSessionUid, actions};
use coverture_core::vm::playback::NowPlaying;
use jni::JNIEnv;
use jni::objects::{GlobalRef, JObject, JValue};
use playback::RepeatMode;

use crate::callbacks::{MediaSessionCallback, MediaSessionHooks};
use crate::main_thread::{main_handler, post_to_main};
use crate::rt::{self, JResult};

use super::{bitmap, jx, res};

/// `IntegerTable.PLAYBACK_NOTIFICATION_CODE`.
pub const PLAYBACK_NOTIFICATION_CODE: i32 = 0xA0A0;

/// `MediaSessionInterface.ACTIONS`.
const ACTIONS: i64 = 1024 /* PLAY_FROM_MEDIA_ID */
    | 2048 /* PLAY_FROM_SEARCH */
    | 4 /* PLAY */
    | 2 /* PAUSE */
    | 512 /* PLAY_PAUSE */
    | 262_144 /* SET_REPEAT_MODE */
    | 2_097_152 /* SET_SHUFFLE_MODE */
    | 32 /* SKIP_TO_NEXT */
    | 16 /* SKIP_TO_PREVIOUS */
    | 4096 /* SKIP_TO_QUEUE_ITEM */
    | 256 /* SEEK_TO */
    | 8 /* REWIND */
    | 1 /* STOP */;

const KEY_PARENT_SUFFIX: &str = ".metadata.PARENT";
const KEY_SUBTITLE_LINK: &str = "androidx.car.app.mediaextensions.KEY_SUBTITLE_LINK_MEDIA_ID";
const KEY_DESCRIPTION_LINK: &str = "androidx.car.app.mediaextensions.KEY_DESCRIPTION_LINK_MEDIA_ID";

pub fn playback_channel_id() -> String {
    format!("{}.channel.PLAYBACK", jx::package())
}

/// `RepeatMode.icon`.
pub fn repeat_icon(mode: RepeatMode) -> &'static str {
    match mode {
        RepeatMode::None => "ic_repeat_off_24",
        RepeatMode::All => "ic_repeat_on_24",
        RepeatMode::Track => "ic_repeat_one_24",
    }
}

pub fn shuffle_icon(shuffled: bool) -> &'static str {
    if shuffled { "ic_shuffle_on_24" } else { "ic_shuffle_off_24" }
}

/// What the notification shows (`PlaybackNotification`'s builder state).
#[derive(Default)]
struct Shown {
    title: String,
    artist: String,
    album: String,
    cover: Option<GlobalRef>,
    playing: bool,
    repeat: Option<RepeatMode>,
    shuffled: bool,
}

pub struct Session {
    rt: AppRuntime,
    session: GlobalRef,
    token: GlobalRef,
    _callback: MediaSessionCallback,
    shown: RefCell<Shown>,
    /// Incremented per metadata update, so a late cover load is dropped.
    generation: Cell<u64>,
    /// A cover is loading (`bitmapProvider.isBusy`): the notification is posted when it's done.
    busy: Cell<bool>,
}

impl Session {
    pub fn new(env: &mut JNIEnv, rt: &AppRuntime) -> JResult<Session> {
        let ctx = rt::context()?;
        let tag = jx::js(env, jx::package())?;
        let session = env.new_object("android/media/session/MediaSession", "(Landroid/content/Context;Ljava/lang/String;)V", &[JValue::Object(ctx), JValue::Object(&tag)])?;
        let callback = MediaSessionCallback::new(env, Arc::new(Callbacks { rt: rt.clone() }))?;
        env.call_method(
            &session,
            "setCallback",
            "(Landroid/media/session/MediaSession$Callback;Landroid/os/Handler;)V",
            &[JValue::Object(callback.as_obj()), JValue::Object(main_handler().as_obj())],
        )?;
        // FLAG_HANDLES_MEDIA_BUTTONS | FLAG_HANDLES_TRANSPORT_CONTROLS (no-ops on newer versions).
        env.call_method(&session, "setFlags", "(I)V", &[JValue::Int(3)])?;
        // MediaSessionCompat registered the manifest media button receiver, so media buttons can
        // restart playback after the session is gone.
        jx::try_java(env, "setting the media button receiver", |env| {
            if rt::sdk_int() >= 34 {
                let cn = jx::component_name(env, jx::MEDIA_BUTTON_RECEIVER)?;
                env.call_method(&session, "setMediaButtonBroadcastReceiver", "(Landroid/content/ComponentName;)V", &[JValue::Object(&cn)])?;
            } else {
                let i = jx::component_intent(env, jx::MEDIA_BUTTON_RECEIVER, Some("android.intent.action.MEDIA_BUTTON"))?;
                // The system fills the KeyEvent in when it sends this intent, so it must be
                // mutable (an immutable one silently drops the fill-in and the receiver can't
                // tell which button was pressed). Same flags as MediaSessionCompat.
                let flags = if rt::sdk_int() >= 31 { jx::FLAG_MUTABLE } else { 0 };
                let pi = env
                    .call_static_method(
                        "android/app/PendingIntent",
                        "getBroadcast",
                        "(Landroid/content/Context;ILandroid/content/Intent;I)Landroid/app/PendingIntent;",
                        &[JValue::Object(ctx), JValue::Int(0), JValue::Object(&i), JValue::Int(flags)],
                    )?
                    .l()?;
                env.call_method(&session, "setMediaButtonReceiver", "(Landroid/app/PendingIntent;)V", &[JValue::Object(&pi)])?;
            }
            Ok(())
        });
        let main = jx::main_pending_intent(env)?;
        env.call_method(&session, "setSessionActivity", "(Landroid/app/PendingIntent;)V", &[JValue::Object(&main)])?;
        let title = rt.resolve(&coverture_core::text::Text::res("lbl_queue"));
        let t = jx::js(env, &title)?;
        env.call_method(&session, "setQueueTitle", "(Ljava/lang/CharSequence;)V", &[JValue::Object(&t)])?;
        env.call_method(&session, "setActive", "(Z)V", &[JValue::Bool(1)])?;
        let token = env.call_method(&session, "getSessionToken", "()Landroid/media/session/MediaSession$Token;", &[])?.l()?;
        let name = rt.resolve(&coverture_core::text::Text::res("lbl_playback"));
        jx::ensure_channel(env, &playback_channel_id(), &name, 2, true)?;
        Ok(Session {
            rt: rt.clone(),
            session: env.new_global_ref(session)?,
            token: env.new_global_ref(token)?,
            _callback: callback,
            shown: RefCell::new(Shown { repeat: None, ..Default::default() }),
            generation: Cell::new(0),
            busy: Cell::new(false),
        })
    }

    pub fn token(&self) -> &JObject<'static> {
        self.token.as_obj()
    }

    pub fn release(&self, env: &mut JNIEnv) {
        jx::try_java(env, "releasing the media session", |env| {
            env.call_method(self.session.as_obj(), "setActive", "(Z)V", &[JValue::Bool(0)])?;
            env.call_method(self.session.as_obj(), "release", "()V", &[])?;
            Ok(())
        });
    }

    pub fn is_busy(&self) -> bool {
        self.busy.get()
    }

    /// Everything (session creation / new playback).
    pub fn sync_all(&self, env: &mut JNIEnv) {
        self.update_queue(env);
        self.update_state(env);
        self.update_actions();
        self.update_metadata(env);
    }

    /// `updateMediaMetadata`: the metadata now, the cover asynchronously; when the cover is
    /// ready (or there is none) the service re-posts the notification
    /// ([`is_busy`](Self::is_busy) tells whether a cover is still loading).
    pub fn update_metadata(&self, env: &mut JNIEnv) {
        let generation = self.generation.get() + 1;
        self.generation.set(generation);
        let Some(meta) = auto::session_metadata(&self.rt) else {
            log::debug!("nothing playing, resetting the media session");
            self.busy.set(false);
            jx::try_java(env, "clearing metadata", |env| {
                let b = env.new_object("android/media/MediaMetadata$Builder", "()V", &[])?;
                let m = env.call_method(&b, "build", "()Landroid/media/MediaMetadata;", &[])?.l()?;
                env.call_method(self.session.as_obj(), "setMetadata", "(Landroid/media/MediaMetadata;)V", &[JValue::Object(&m)])?;
                Ok(())
            });
            return;
        };
        let song = self.rt.playback().current_song();
        let links = song.as_ref().map(|s| {
            let lib = s.library();
            let sg = s.song();
            let artist = sg.artists.first().map(|a| MediaSessionUid::Item(lib.artist(*a).uid).to_string());
            let album = MediaSessionUid::Item(lib.album(sg.album).uid).to_string();
            (artist, album)
        });
        let resolve = |t: &coverture_core::text::Text| self.rt.resolve(t);
        let title = resolve(&meta.title);
        let artist = resolve(&meta.artist);
        let album = resolve(&meta.album);
        {
            let mut s = self.shown.borrow_mut();
            s.title = title.clone();
            s.artist = artist.clone();
            s.album = album.clone();
        }
        let built = (|| -> JResult<GlobalRef> {
            let b = env.new_object("android/media/MediaMetadata$Builder", "()V", &[])?;
            let put_text = |env: &mut JNIEnv, key: &str, v: &str| -> JResult<()> {
                let k = jx::js(env, key)?;
                let v = jx::js(env, v)?;
                env.call_method(&b, "putText", "(Ljava/lang/String;Ljava/lang/CharSequence;)Landroid/media/MediaMetadata$Builder;", &[JValue::Object(&k), JValue::Object(&v)])?;
                Ok(())
            };
            let put_long = |env: &mut JNIEnv, key: &str, v: i64| -> JResult<()> {
                let k = jx::js(env, key)?;
                env.call_method(&b, "putLong", "(Ljava/lang/String;J)Landroid/media/MediaMetadata$Builder;", &[JValue::Object(&k), JValue::Long(v)])?;
                Ok(())
            };
            put_text(env, "android.media.metadata.TITLE", &title)?;
            put_text(env, "android.media.metadata.ALBUM", &album)?;
            put_text(env, "android.media.metadata.ARTIST", &artist)?;
            put_text(env, "android.media.metadata.ALBUM_ARTIST", &resolve(&meta.album_artist))?;
            put_text(env, "android.media.metadata.AUTHOR", &artist)?;
            put_text(env, "android.media.metadata.COMPOSER", &artist)?;
            put_text(env, "android.media.metadata.WRITER", &artist)?;
            put_text(env, "android.media.metadata.GENRE", &resolve(&meta.genre))?;
            put_text(env, "android.media.metadata.DISPLAY_TITLE", &title)?;
            put_text(env, "android.media.metadata.DISPLAY_SUBTITLE", &artist)?;
            put_text(env, "android.media.metadata.DISPLAY_DESCRIPTION", &album)?;
            put_long(env, "android.media.metadata.DURATION", meta.duration_ms)?;
            put_text(env, &format!("{}{KEY_PARENT_SUFFIX}", jx::package()), &resolve(&meta.parent))?;
            if let Some((artist_id, album_id)) = &links {
                if let Some(a) = artist_id {
                    put_text(env, KEY_SUBTITLE_LINK, a)?;
                }
                put_text(env, KEY_DESCRIPTION_LINK, album_id)?;
            }
            if let Some(t) = meta.track {
                put_long(env, "android.media.metadata.TRACK_NUMBER", t as i64)?;
            }
            if let Some(d) = meta.disc {
                put_long(env, "android.media.metadata.DISC_NUMBER", d as i64)?;
            }
            if let Some(date) = &meta.date {
                let k = jx::js(env, "android.media.metadata.DATE")?;
                let v = jx::js(env, &resolve(date))?;
                env.call_method(&b, "putString", "(Ljava/lang/String;Ljava/lang/String;)Landroid/media/MediaMetadata$Builder;", &[JValue::Object(&k), JValue::Object(&v)])?;
            }
            if let Some(y) = meta.year {
                put_long(env, "android.media.metadata.YEAR", y as i64)?;
            }
            env.new_global_ref(b)
        })();
        let builder = match built {
            Ok(b) => b,
            Err(e) => {
                rt::log_error(env, "building media metadata", &e);
                return;
            }
        };
        // Set it right away without art, so the text is current even while the cover loads.
        self.apply_metadata(env, &builder, None);
        let request = song.as_ref().and_then(|s| NowPlaying::of(s).cover);
        let Some(request) = request else {
            self.shown.borrow_mut().cover = None;
            self.busy.set(false);
            return;
        };
        self.busy.set(true);
        let size = res::dp(320.0).round() as u32;
        self.rt.images().load_async(request, size, ImageStyle { square: false, ..Default::default() }, move |img| {
            post_to_main(move || {
                let Some(service) = super::service::current() else { return };
                let session = &service.session;
                if session.generation.get() != generation {
                    return;
                }
                let _ = rt::with_env(|env| {
                    session.apply_metadata(env, &builder, img.as_deref());
                    Ok(())
                });
                session.busy.set(false);
                service.update_foreground(super::service::Change::MediaSession);
            });
        });
    }

    fn apply_metadata(&self, env: &mut JNIEnv, builder: &GlobalRef, cover: Option<&CoverImage>) {
        jx::try_java(env, "setting metadata", |env| {
            let b = builder.as_obj();
            if let Some(img) = cover {
                let bm = bitmap::to_bitmap(env, img)?;
                for key in ["android.media.metadata.ART", "android.media.metadata.ALBUM_ART"] {
                    let k = jx::js(env, key)?;
                    env.call_method(b, "putBitmap", "(Ljava/lang/String;Landroid/graphics/Bitmap;)Landroid/media/MediaMetadata$Builder;", &[JValue::Object(&k), JValue::Object(&bm)])?;
                }
                self.shown.borrow_mut().cover = Some(env.new_global_ref(bm)?);
            } else {
                self.shown.borrow_mut().cover = None;
            }
            let m = env.call_method(b, "build", "()Landroid/media/MediaMetadata;", &[])?.l()?;
            env.call_method(self.session.as_obj(), "setMetadata", "(Landroid/media/MediaMetadata;)V", &[JValue::Object(&m)])?;
            Ok(())
        });
    }

    /// `updateQueue`.
    pub fn update_queue(&self, env: &mut JNIEnv) {
        let queue = self.rt.playback().queue();
        jx::try_java(env, "setting the queue", |env| {
            let list = jx::array_list(env)?;
            let authority = super::provider::cover_authority();
            for (i, song) in queue.iter().enumerate() {
                env.with_local_frame(16, |env| -> JResult<()> {
                    let lib = song.library();
                    let s = song.song();
                    let d = env.new_object("android/media/MediaDescription$Builder", "()V", &[])?;
                    let set = |env: &mut JNIEnv, m: &str, sig: &str, v: &JObject| -> JResult<()> {
                        env.call_method(&d, m, format!("({sig})Landroid/media/MediaDescription$Builder;"), &[JValue::Object(v)])?;
                        Ok(())
                    };
                    let id = jx::js(env, &MediaSessionUid::Item(s.uid).to_string())?;
                    set(env, "setMediaId", "Ljava/lang/String;", &id)?;
                    let t = jx::js(env, &self.rt.resolve(&coverture_core::format::name(&s.name)))?;
                    set(env, "setTitle", "Ljava/lang/CharSequence;", &t)?;
                    let a = jx::js(env, &self.rt.resolve(&coverture_core::format::artist_names(lib, &s.artists)))?;
                    set(env, "setSubtitle", "Ljava/lang/CharSequence;", &a)?;
                    let al = jx::js(env, &self.rt.resolve(&coverture_core::format::name(&lib.album(s.album).name)))?;
                    set(env, "setDescription", "Ljava/lang/CharSequence;", &al)?;
                    if let Some(c) = &s.cover {
                        let u = crate::callbacks::parse_uri(env, &format!("content://{authority}/covers/{}", c.id()))?;
                        set(env, "setIconUri", "Landroid/net/Uri;", &u)?;
                    }
                    let mu = crate::callbacks::parse_uri(env, &s.uri)?;
                    set(env, "setMediaUri", "Landroid/net/Uri;", &mu)?;
                    let extras = jx::bundle(env)?;
                    jx::bundle_put_int(env, &extras, auto::KEY_QUEUE_POS, i as i32)?;
                    set(env, "setExtras", "Landroid/os/Bundle;", &extras)?;
                    let desc = env.call_method(&d, "build", "()Landroid/media/MediaDescription;", &[])?.l()?;
                    let item = env.new_object("android/media/session/MediaSession$QueueItem", "(Landroid/media/MediaDescription;J)V", &[JValue::Object(&desc), JValue::Long(i as i64)])?;
                    jx::list_add(env, &list, &item)
                })?;
            }
            log::debug!("uploading {} songs to the media session queue", queue.len());
            env.call_method(self.session.as_obj(), "setQueue", "(Ljava/util/List;)V", &[JValue::Object(&list)])?;
            Ok(())
        });
    }

    /// `invalidateSessionState`.
    pub fn update_state(&self, env: &mut JNIEnv) {
        let pm = self.rt.playback();
        let progression = pm.progression();
        let index = pm.index().map_or(-1, |i| i as i64);
        let repeat = pm.repeat_mode();
        let shuffled = pm.is_shuffled();
        jx::try_java(env, "setting the playback state", |env| {
            let b = env.new_object("android/media/session/PlaybackState$Builder", "()V", &[])?;
            let state = if progression.is_playing { 3 } else { 2 };
            let speed = if progression.is_advancing { 1.0f32 } else { 0.0 };
            let now = jx::elapsed_realtime(env)?;
            let update_time = now - progression.created_at.elapsed().as_millis() as i64;
            env.call_method(
                &b,
                "setState",
                "(IJFJ)Landroid/media/session/PlaybackState$Builder;",
                &[JValue::Int(state), JValue::Long(progression.init_position_ms as i64), JValue::Float(speed), JValue::Long(update_time)],
            )?;
            env.call_method(&b, "setActions", "(J)Landroid/media/session/PlaybackState$Builder;", &[JValue::Long(ACTIONS)])?;
            env.call_method(&b, "setActiveQueueItemId", "(J)Landroid/media/session/PlaybackState$Builder;", &[JValue::Long(index)])?;
            for (action, name, icon) in [
                (actions::INC_REPEAT_MODE, "desc_change_repeat", repeat_icon(repeat)),
                (actions::INVERT_SHUFFLE, "desc_shuffle", shuffle_icon(shuffled)),
            ] {
                let a = jx::js(env, action)?;
                let n = jx::js(env, &self.rt.resolve(&coverture_core::text::Text::res(name)))?;
                let icon = res::drawable(env, icon);
                let cb = env.new_object(
                    "android/media/session/PlaybackState$CustomAction$Builder",
                    "(Ljava/lang/String;Ljava/lang/CharSequence;I)V",
                    &[JValue::Object(&a), JValue::Object(&n), JValue::Int(icon)],
                )?;
                let ca = env.call_method(&cb, "build", "()Landroid/media/session/PlaybackState$CustomAction;", &[])?.l()?;
                env.call_method(
                    &b,
                    "addCustomAction",
                    "(Landroid/media/session/PlaybackState$CustomAction;)Landroid/media/session/PlaybackState$Builder;",
                    &[JValue::Object(&ca)],
                )?;
            }
            let s = env.call_method(&b, "build", "()Landroid/media/session/PlaybackState;", &[])?.l()?;
            env.call_method(self.session.as_obj(), "setPlaybackState", "(Landroid/media/session/PlaybackState;)V", &[JValue::Object(&s)])?;
            Ok(())
        });
        self.shown.borrow_mut().playing = progression.is_playing;
    }

    /// `invalidateNotificationActions` (the repeat / shuffle buttons).
    pub fn update_actions(&self) {
        let pm = self.rt.playback();
        let mut s = self.shown.borrow_mut();
        s.repeat = Some(pm.repeat_mode());
        s.shuffled = pm.is_shuffled();
        s.playing = pm.progression().is_playing;
    }

    /// Builds the playback notification from the current state.
    pub fn notification<'l>(&self, env: &mut JNIEnv<'l>) -> JResult<JObject<'l>> {
        let s = self.shown.borrow();
        let b = jx::notification_builder(env, &playback_channel_id())?;
        let small = res::drawable(env, "ic_auxio_24");
        jx::nb(env, &b, "setSmallIcon", "I", &[JValue::Int(small)])?;
        let cat = jx::js(env, "transport")?;
        jx::nb(env, &b, "setCategory", "Ljava/lang/String;", &[JValue::Object(&cat)])?;
        jx::nb(env, &b, "setShowWhen", "Z", &[JValue::Bool(0)])?;
        jx::nb_silent(env, &b)?;
        if rt::sdk_int() < 26 {
            jx::nb(env, &b, "setPriority", "I", &[JValue::Int(-1)])?;
        }
        let main = jx::main_pending_intent(env)?;
        jx::nb(env, &b, "setContentIntent", "Landroid/app/PendingIntent;", &[JValue::Object(&main)])?;
        jx::nb(env, &b, "setVisibility", "I", &[JValue::Int(1)])?;
        let buttons = [
            (actions::INC_REPEAT_MODE, repeat_icon(s.repeat.unwrap_or(RepeatMode::None))),
            (actions::SKIP_PREV, "ic_skip_prev_24"),
            (actions::PLAY_PAUSE, if s.playing { "ic_pause_24" } else { "ic_play_24" }),
            (actions::SKIP_NEXT, "ic_skip_next_24"),
            (actions::INVERT_SHUFFLE, shuffle_icon(s.shuffled)),
        ];
        for (action, icon) in buttons {
            let icon_id = res::drawable(env, icon);
            let pi = jx::broadcast_pending_intent(env, action, jx::REQUEST_CODE)?;
            let title = jx::js(env, action)?;
            let icon = env
                .call_static_method(
                    "android/graphics/drawable/Icon",
                    "createWithResource",
                    "(Landroid/content/Context;I)Landroid/graphics/drawable/Icon;",
                    &[JValue::Object(rt::context()?), JValue::Int(icon_id)],
                )?
                .l()?;
            let ab = env.new_object(
                "android/app/Notification$Action$Builder",
                "(Landroid/graphics/drawable/Icon;Ljava/lang/CharSequence;Landroid/app/PendingIntent;)V",
                &[JValue::Object(&icon), JValue::Object(&title), JValue::Object(&pi)],
            )?;
            let a = env.call_method(&ab, "build", "()Landroid/app/Notification$Action;", &[])?.l()?;
            jx::nb(env, &b, "addAction", "Landroid/app/Notification$Action;", &[JValue::Object(&a)])?;
        }
        let style = env.new_object("android/app/Notification$MediaStyle", "()V", &[])?;
        env.call_method(&style, "setMediaSession", "(Landroid/media/session/MediaSession$Token;)Landroid/app/Notification$MediaStyle;", &[JValue::Object(self.token.as_obj())])?;
        let compact = env.new_int_array(3)?;
        env.set_int_array_region(&compact, 0, &[1, 2, 3])?;
        env.call_method(&style, "setShowActionsInCompactView", "([I)Landroid/app/Notification$MediaStyle;", &[JValue::Object(&compact)])?;
        jx::nb(env, &b, "setStyle", "Landroid/app/Notification$Style;", &[JValue::Object(&style)])?;
        let large = match &s.cover {
            Some(c) => env.new_local_ref(c.as_obj())?,
            None => bitmap::empty_bitmap(env, 2, 2)?,
        };
        jx::nb(env, &b, "setLargeIcon", "Landroid/graphics/Bitmap;", &[JValue::Object(&large)])?;
        jx::nb_text(env, &b, "setContentTitle", &s.title)?;
        jx::nb_text(env, &b, "setContentText", &s.artist)?;
        jx::nb_text(env, &b, "setSubText", &s.album)?;
        env.call_method(&b, "build", "()Landroid/app/Notification;", &[])?.l()
    }
}

// ---------------------------------------------------------------------------------------------
// MediaSession callbacks (MediaSessionInterface)
// ---------------------------------------------------------------------------------------------

struct Callbacks {
    rt: AppRuntime,
}

impl MediaSessionHooks for Callbacks {
    fn on_play(&self, _env: &mut JNIEnv) {
        self.rt.playback().set_playing(true);
    }
    fn on_pause(&self, _env: &mut JNIEnv) {
        self.rt.playback().set_playing(false);
    }
    fn on_stop(&self, env: &mut JNIEnv) {
        // Get the service to shut down with the EXIT action.
        send_own_broadcast(env, actions::EXIT);
    }
    fn on_skip_to_next(&self, _env: &mut JNIEnv) {
        self.rt.playback().next();
    }
    fn on_skip_to_previous(&self, _env: &mut JNIEnv) {
        self.rt.playback().prev();
    }
    fn on_fast_forward(&self, _env: &mut JNIEnv) {
        self.rt.playback().next();
    }
    fn on_rewind(&self, _env: &mut JNIEnv) {
        auto::rewind(&self.rt);
    }
    fn on_seek_to(&self, _env: &mut JNIEnv, position_ms: i64) {
        self.rt.playback().seek_to(position_ms.max(0) as u64);
    }
    fn on_skip_to_queue_item(&self, _env: &mut JNIEnv, id: i64) {
        if id >= 0 {
            self.rt.playback().goto(id as usize);
        }
    }
    fn on_custom_action(&self, env: &mut JNIEnv, action: &str, extras: &JObject) {
        match action {
            COMPAT_ACTION_SET_REPEAT_MODE => {
                let mode = jx::try_java(env, "reading the repeat mode", |env| jx::bundle_int(env, extras, COMPAT_ARGUMENT_REPEAT_MODE, 0));
                if let Some(mode) = mode {
                    self.rt.playback().set_repeat_mode(compat_repeat_mode(mode));
                }
            }
            COMPAT_ACTION_SET_SHUFFLE_MODE => {
                let mode = jx::try_java(env, "reading the shuffle mode", |env| jx::bundle_int(env, extras, COMPAT_ARGUMENT_SHUFFLE_MODE, 0));
                if let Some(mode) = mode {
                    self.rt.playback().set_shuffled(compat_shuffled(mode));
                }
            }
            // Forward to the system receiver (which also handles the notification buttons).
            _ => send_own_broadcast(env, action),
        }
    }
    fn on_play_from_media_id(&self, env: &mut JNIEnv, media_id: &str, extras: &JObject) {
        let child_of = jx::bundle_str(env, extras, auto::KEY_CHILD_OF).ok().flatten();
        match auto::play_from_media_id(&self.rt, media_id, child_of.as_deref()) {
            Some(cmd) => self.rt.playback().play(cmd),
            None => log::warn!("cannot play media id {media_id}"),
        }
    }
    fn on_play_from_search(&self, env: &mut JNIEnv, query: &str, extras: &JObject) {
        let get = |env: &mut JNIEnv, k: &str| jx::bundle_str(env, extras, k).ok().flatten();
        let search = auto::SearchExtras {
            focus: get(env, "android.intent.extra.focus"),
            title: get(env, "android.intent.extra.title"),
            album: get(env, "android.intent.extra.album"),
            artist: get(env, "android.intent.extra.artist"),
            genre: get(env, "android.intent.extra.genre"),
            playlist: get(env, "android.intent.extra.playlist"),
        };
        match auto::play_from_search(&self.rt, query, &search) {
            Some(cmd) => self.rt.playback().play(cmd),
            None => log::warn!("nothing found for search {query:?}"),
        }
    }
    // No `on_command`: MediaControllerCompat only sends its queue commands (add / remove queue
    // item) to sessions advertising FLAG_HANDLES_QUEUE_COMMANDS, which neither this session nor
    // the original's ever set (and their MediaDescriptionCompat argument couldn't be unparcelled
    // here anyway), so the original's onAddQueueItem / onRemoveQueueItem were unreachable too.
}

/// `MediaSessionCompat.ACTION_SET_REPEAT_MODE` / `ACTION_SET_SHUFFLE_MODE` and their arguments:
/// how `MediaControllerCompat.TransportControls.setRepeatMode` / `setShuffleMode` reach a
/// framework session (as custom actions).
const COMPAT_ACTION_SET_REPEAT_MODE: &str = "android.support.v4.media.session.action.SET_REPEAT_MODE";
const COMPAT_ACTION_SET_SHUFFLE_MODE: &str = "android.support.v4.media.session.action.SET_SHUFFLE_MODE";
const COMPAT_ARGUMENT_REPEAT_MODE: &str = "android.support.v4.media.session.action.ARGUMENT_REPEAT_MODE";
const COMPAT_ARGUMENT_SHUFFLE_MODE: &str = "android.support.v4.media.session.action.ARGUMENT_SHUFFLE_MODE";

/// `MediaSessionInterface.onSetRepeatMode`: `PlaybackStateCompat.REPEAT_MODE_*` (NONE 0, ONE 1,
/// ALL 2, GROUP 3) to a repeat mode.
fn compat_repeat_mode(mode: i32) -> RepeatMode {
    match mode {
        2 | 3 => RepeatMode::All,
        1 => RepeatMode::Track,
        _ => RepeatMode::None,
    }
}

/// `MediaSessionInterface.onSetShuffleMode`: `PlaybackStateCompat.SHUFFLE_MODE_*` (NONE 0, ALL 1,
/// GROUP 2) to shuffled or not.
fn compat_shuffled(mode: i32) -> bool {
    matches!(mode, 1 | 2)
}

/// `context.sendBroadcast(Intent(action).setPackage(pkg))`.
pub fn send_own_broadcast(env: &mut JNIEnv, action: &str) {
    jx::try_java(env, "sendBroadcast", |env| {
        let i = jx::own_intent(env, action)?;
        env.call_method(rt::context()?, "sendBroadcast", "(Landroid/content/Intent;)V", &[JValue::Object(&i)])?;
        Ok(())
    });
}
