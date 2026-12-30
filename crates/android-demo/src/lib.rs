//! On-device test app for `coverture-android`: a small UI in `MainActivity` (and a second window
//! in `LockscreenActivity`), tone playback through the playback engine + `AudioTrackSink`, and
//! a self-test of the `MediaCodec` fallback decoder on an Opus file encoded on the device.
//!
//! Everything interesting is logged under the `Coverture` logcat tag with a `DEMO:` prefix.

#![cfg(target_os = "android")]

mod kit;
mod media;

use std::cell::{OnceCell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex, OnceLock};

use coverture_android::audio::{AudioFocus, AudioTrackSink, FocusPlayer, MediaCodecDecoder, broadcast_audio_effect_session, on_becoming_noisy};
use coverture_android::callbacks::{JavaProxy, Receiver};
use coverture_android::components::{Activity, ActivityHooks, ActivityKind, Components, set_components};
use coverture_android::jni::JNIEnv;
use coverture_android::jni::objects::{JObject, JValue};
use coverture_android::rt;
use kit::{BODY, Column, HEADING, TITLE};
use playback::{
    FallbackDecoder, MediaSource, Parent, PlaybackCommand, PlaybackConfig, PlaybackHost, PlaybackListener,
    PlaybackStateManager, Progression, ReplayGainAdjustment, Track, TrackMedia,
};
use coverture_ui::{Align, Color, Image, Rect, Scroll, SharedString, Ui, Window, mark_dirty};

/// One demo window and what it shows.
struct DemoWindow {
    window: Window,
    second: bool,
    status: RefCell<String>,
    typed: RefCell<SharedString>,
    animate: RefCell<bool>,
    scroll: Rc<Scroll>,
    thumbs: Vec<Image>,
}

impl DemoWindow {
    fn set_status(&self, text: String) {
        *self.status.borrow_mut() = text;
        mark_dirty();
    }

    fn view(self: &Rc<Self>, ui: &mut Ui) {
        let mut col = Column::new(ui, self.window.system_dark());
        let c = col.c;
        col.text(ui, if self.second { "Second window (LockscreenActivity)" } else { "Coverture Android demo" }, &HEADING, c.text);
        col.text(ui, "Unicode: Ελληνικά · Русский · 日本語 · 한국어 · العربية · हिन्दी", &BODY, c.text);
        if !self.second {
            col.buttons(ui, &[
                ("Play WAV", Rc::new(|| player().play_file("tone.wav"))),
                ("Play Opus", Rc::new(|| player().play_file("tone_ref.opus"))),
                ("Play/Pause", Rc::new(|| player().toggle())),
            ]);
        }
        let me = self.clone();
        let animate: Rc<dyn Fn()> = Rc::new(move || {
            me.animate.replace_with(|on| !*on);
            mark_dirty();
        });
        if self.second {
            col.buttons(ui, &[("Animate", animate)]);
        } else {
            col.buttons(ui, &[("2nd window", Rc::new(open_second)), ("Focus test", Rc::new(focus_steal_test)), ("Animate", animate)]);
        }
        let typed = self.typed.borrow().clone();
        let me = self.clone();
        col.field(ui, &typed, move |t| {
            me.typed.replace(t);
            mark_dirty();
        });
        col.text(ui, &format!("Typed: {typed}"), &BODY, c.text);
        col.text(ui, &self.status.borrow(), &BODY, c.text);

        let bar = col.take(36.0);
        ui.rect(bar, 6.0, c.button);
        let mut phase = 0.0;
        if *self.animate.borrow() {
            phase = ui.now().as_secs_f32();
            ui.keep_animating();
        }
        let x = bar.x + (bar.w - 36.0) * (1.0 + (phase * std::f32::consts::PI).sin()) / 2.0;
        ui.rect(Rect::new(x, bar.y, 36.0, 36.0), 18.0, Color::rgb(230, 90, 60));

        let me = self.clone();
        let clicked: Rc<dyn Fn(usize)> = Rc::new(move |i| {
            me.set_status(format!("Clicked Row {i}"));
            log::info!("DEMO: row clicked {i}");
        });
        col.list(ui, &self.scroll, 200, 64.0, clicked, |ui, i, r| {
            let mut r = r.inset(6.0, 6.0);
            let swatch = Color::rgb((i * 53 % 256) as u8, (i * 97 % 256) as u8, (i * 151 % 256) as u8);
            ui.rect(Rect::new(r.x, r.y, 52.0, r.h), 8.0, swatch);
            ui.image(Rect::new(r.x + 62.0, r.y, 52.0, r.h), &self.thumbs[i % self.thumbs.len()], 0.0);
            r = Rect::new(r.x + 124.0, r.y, r.w - 124.0, r.h);
            let title = r.cut_top(r.h / 2.0);
            ui.text(title, &format!("Row {i}").into(), &TITLE, Align::Left, c.text);
            ui.text(r, &format!("Subtitle with some text · item #{i}").into(), &BODY, Align::Left, c.dim);
        });
    }
}

coverture_android::android_main!(init);

fn init() {
    log::info!("DEMO: init");
    set_components(Components {
        activity: Some(Box::new(|_env, activity| match activity.kind() {
            ActivityKind::Main | ActivityKind::Lockscreen => Some(Rc::new(DemoActivity) as Rc<dyn ActivityHooks>),
            ActivityKind::TaskerConfig => None,
        })),
        ..Default::default()
    });
}

// ---------------------------------------------------------------------------------------------
// UI
// ---------------------------------------------------------------------------------------------

thread_local! {
    static MAIN_UI: OnceCell<Rc<DemoWindow>> = const { OnceCell::new() };
    static SECOND_UI: OnceCell<Rc<DemoWindow>> = const { OnceCell::new() };
}

fn with_ui<R>(kind: ActivityKind, f: impl FnOnce(&DemoWindow) -> R) -> R {
    let cell = match kind {
        ActivityKind::Lockscreen => &SECOND_UI,
        _ => &MAIN_UI,
    };
    cell.with(|c| f(c.get_or_init(|| create_ui(kind))))
}

fn set_status(text: String) {
    log::info!("DEMO: status: {text}");
    let _ = coverture_ui::invoke_from_event_loop(move || {
        MAIN_UI.with(|c| {
            if let Some(ui) = c.get() {
                ui.set_status(text);
            }
        })
    });
}

fn thumbnail(seed: u32) -> Image {
    let rgba: Vec<u8> = (0..64 * 64u32)
        .flat_map(|i| {
            let (x, y) = (i % 64, i / 64);
            [(x * 4 + seed * 37) as u8, (y * 4 + seed * 91) as u8, ((x ^ y) * 4 + seed * 13) as u8, 255]
        })
        .collect();
    Image::from_rgba8(64, 64, &rgba)
}

fn create_ui(kind: ActivityKind) -> Rc<DemoWindow> {
    let ui = Rc::new(DemoWindow {
        window: Window::new().expect("creating the window"),
        second: kind == ActivityKind::Lockscreen,
        status: RefCell::new("Idle".into()),
        typed: RefCell::default(),
        animate: RefCell::new(true),
        scroll: Scroll::new(),
        thumbs: (0..8).map(thumbnail).collect(),
    });
    // Weak: the window belongs to the state it shows.
    let weak = Rc::downgrade(&ui);
    ui.window.set_view(move |ui| {
        if let Some(w) = weak.upgrade() {
            w.view(ui);
        }
    });
    ui
}

fn open_second() {
    let _ = rt::with_env(|env| {
        let Some(main) = Activity::find(ActivityKind::Main) else { return Ok(()) };
        let class = rt::class(env, "org/oxycblt/auxio/playback/lockscreen/LockscreenActivity")?;
        let intent = env.new_object(
            "android/content/Intent",
            "(Landroid/content/Context;Ljava/lang/Class;)V",
            &[JValue::Object(main.obj()), JValue::Object(class.as_obj())],
        )?;
        main.start_activity(env, &intent)
    });
}

/// Another focus owner (in this process) takes transient focus for 3 s, then abandons it: the
/// player must pause (LOSS_TRANSIENT) and resume (GAIN).
fn focus_steal_test() {
    let r = rt::with_env(|env| {
        let listener = JavaProxy::new(env, &["android/media/AudioManager$OnAudioFocusChangeListener"], |env, call| {
            if call.name == "onAudioFocusChange" {
                log::info!("DEMO: focus thief got change {:?}", call.arg_i64(env, 0)?);
            }
            Ok(JObject::null())
        })?;
        let attrs = coverture_android::audio::media_attributes(env)?;
        let b = env.new_object("android/media/AudioFocusRequest$Builder", "(I)V", &[JValue::Int(2 /* GAIN_TRANSIENT */)])?;
        env.call_method(&b, "setAudioAttributes", "(Landroid/media/AudioAttributes;)Landroid/media/AudioFocusRequest$Builder;", &[JValue::Object(&attrs)])?;
        env.call_method(
            &b,
            "setOnAudioFocusChangeListener",
            "(Landroid/media/AudioManager$OnAudioFocusChangeListener;)Landroid/media/AudioFocusRequest$Builder;",
            &[JValue::Object(listener.as_obj())],
        )?;
        let request = env.call_method(&b, "build", "()Landroid/media/AudioFocusRequest;", &[])?.l()?;
        let am = rt::system_service(env, "audio")?;
        let result = env.call_method(&am, "requestAudioFocus", "(Landroid/media/AudioFocusRequest;)I", &[JValue::Object(&request)])?.i()?;
        log::info!("DEMO: focus thief requested GAIN_TRANSIENT: result {result}");
        Ok((listener, env.new_global_ref(request)?))
    });
    let Ok((listener, request)) = r else {
        log::error!("DEMO: focus test failed to start");
        return;
    };
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_secs(3));
        let _ = rt::with_env(|env| {
            let am = rt::system_service(env, "audio")?;
            env.call_method(&am, "abandonAudioFocusRequest", "(Landroid/media/AudioFocusRequest;)I", &[JValue::Object(request.as_obj())])?;
            log::info!("DEMO: focus thief abandoned focus");
            Ok(())
        });
        drop(listener);
    });
}

struct DemoActivity;

impl ActivityHooks for DemoActivity {
    fn on_create(&self, env: &mut JNIEnv, activity: &Activity, saved: &JObject) {
        log::info!("DEMO: {:?} onCreate (restored: {})", activity, !saved.is_null());
        with_ui(activity.kind(), |ui| {
            if let Err(e) = coverture_android::ui::set_content(env, activity, &ui.window) {
                log::error!("DEMO: set_content failed: {e}");
            }
        });
        if activity.kind() == ActivityKind::Main {
            prepare_media_in_background();
        }
    }
    fn on_start(&self, _env: &mut JNIEnv, activity: &Activity) {
        log::info!("DEMO: {activity:?} onStart");
    }
    fn on_resume(&self, _env: &mut JNIEnv, activity: &Activity) {
        log::info!("DEMO: {activity:?} onResume");
    }
    fn on_pause(&self, _env: &mut JNIEnv, activity: &Activity) {
        log::info!("DEMO: {activity:?} onPause");
    }
    fn on_stop(&self, _env: &mut JNIEnv, activity: &Activity) {
        log::info!("DEMO: {activity:?} onStop");
    }
    fn on_destroy(&self, env: &mut JNIEnv, activity: &Activity) {
        log::info!("DEMO: {activity:?} onDestroy (changing configurations: {})", activity.is_changing_configurations(env));
    }
    fn on_window_focus_changed(&self, _env: &mut JNIEnv, activity: &Activity, has_focus: bool) {
        log::info!("DEMO: {activity:?} window focus {has_focus}");
    }
    fn on_back_pressed(&self, _env: &mut JNIEnv, activity: &Activity) -> bool {
        log::info!("DEMO: {activity:?} back pressed (default handling)");
        false
    }
}

// ---------------------------------------------------------------------------------------------
// Media + playback
// ---------------------------------------------------------------------------------------------

fn files_dir() -> PathBuf {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| rt::with_env(rt::files_dir).unwrap_or_else(|_| PathBuf::from("/data/local/tmp"))).clone()
}

fn prepare_media_in_background() {
    static STARTED: OnceLock<()> = OnceLock::new();
    if STARTED.set(()).is_err() {
        return;
    }
    let dir = files_dir();
    std::thread::Builder::new()
        .name("demo-media".into())
        .spawn(move || {
            let wav = dir.join("tone.wav");
            match media::write_sine_wav(&wav, 44_100, 440.0, 4.0) {
                Ok(()) => log::info!("DEMO: wrote {}", wav.display()),
                Err(e) => log::error!("DEMO: writing {}: {e}", wav.display()),
            }
            let opus = dir.join("tone.opus");
            let source = media::chirp_pcm16(media::OPUS_RATE, 2, 300.0, 900.0, 3.0);
            match media::write_opus(&opus, &source) {
                Ok((frames, packets)) => {
                    let size = std::fs::metadata(&opus).map(|m| m.len()).unwrap_or(0);
                    log::info!("DEMO: wrote {} ({frames} PCM frames encoded, {} packets, {size} bytes)", opus.display(), packets.len());
                    log::info!("DEMO: --- self-test on the AMediaMuxer file ---");
                    fallback_self_test(&opus, &source);
                    let reference = dir.join("tone_ref.opus");
                    match media::write_ogg_opus(&reference, &packets, 312, frames as u64) {
                        Ok(()) => {
                            log::info!("DEMO: --- self-test on the reference Ogg writer file ---");
                            fallback_self_test(&reference, &source);
                        }
                        Err(e) => log::error!("DEMO: writing {}: {e}", reference.display()),
                    }
                }
                Err(e) => log::warn!("DEMO: Opus generation skipped: {e}"),
            }
            set_status("Media ready".into());
        })
        .unwrap();
}

/// Best alignment of `got` (interleaved stereo) within `reference` around `center` (frames):
/// returns (offset, mean abs diff per sample).
fn best_offset(got: &[f32], reference: &[f32], center: i64, range: i64) -> (i64, f32) {
    let n = got.len().min(2 * 2048);
    let mut best = (0, f32::MAX);
    for o in -range..=range {
        let base = center + o;
        if base < 0 || (base as usize) * 2 + n > reference.len() {
            continue;
        }
        let base = base as usize * 2;
        let d = (0..n).map(|i| (got[i] - reference[base + i]).abs()).sum::<f32>() / n as f32;
        if d < best.1 {
            best = (o, d);
        }
    }
    best
}

/// Decodes the Opus file with the fallback decoder: full decode (compared with the source PCM
/// for gapless trimming), then seeks (compared with the full decode for frame accuracy).
fn fallback_self_test(path: &Path, source: &[i16]) {
    let track = DemoTrack::new(path);
    let decoder = MediaCodecDecoder::new();
    let mut stream = match decoder.open(&track) {
        Ok(s) => s,
        Err(e) => {
            log::error!("DEMO: FALLBACK TEST FAILED: open: {e}");
            return;
        }
    };
    let fmt = stream.format();
    let ch = fmt.channels as usize;
    let mut all = Vec::new();
    let t0 = std::time::Instant::now();
    loop {
        match stream.read(&mut all) {
            Ok(true) => {}
            Ok(false) => break,
            Err(e) => {
                log::error!("DEMO: FALLBACK TEST FAILED: read: {e}");
                return;
            }
        }
    }
    let frames = all.len() / ch;
    let source_f: Vec<f32> = source.iter().map(|s| *s as f32 / 32768.0).collect();
    // Where does the decoded audio sit relative to the source? 0 = gapless-correct start.
    let (start_offset, start_err) = best_offset(&all[10_000 * ch..], &source_f, 10_000, 2_000);
    log::info!(
        "DEMO: FALLBACK TEST decode: {} Hz {} ch, {frames} frames decoded (source {}, duration_frames {:?}), offset vs source {start_offset} frames (err {start_err:.4}), {:?}",
        fmt.sample_rate,
        ch,
        source.len() / 2,
        stream.duration_frames(),
        t0.elapsed()
    );
    for target in [0usize, 12_345, 48_000, 100_000] {
        if target + 4096 > frames {
            continue;
        }
        if let Err(e) = stream.seek(target as u64) {
            log::error!("DEMO: FALLBACK TEST FAILED: seek({target}): {e}");
            return;
        }
        let mut got = Vec::new();
        while got.len() < 2048 * ch {
            match stream.read(&mut got) {
                Ok(true) => {}
                _ => break,
            }
        }
        let (offset, err) = best_offset(&got, &all, target as i64, 5_000);
        log::info!("DEMO: FALLBACK TEST seek({target}): output starts at frame {} of the full decode (err {err:.4}) → {}", target as i64 + offset, if offset == 0 { "exact" } else { "OFF" });
    }
    log::info!("DEMO: FALLBACK TEST done");
}

struct DemoTrack {
    uid: String,
    path: String,
}

impl DemoTrack {
    fn new(path: &Path) -> Self {
        let path = path.to_string_lossy().into_owned();
        Self { uid: format!("demo:{path}"), path }
    }
}

impl TrackMedia for DemoTrack {
    fn uri(&self) -> &str {
        &self.path
    }
    fn open(&self) -> std::io::Result<Box<dyn MediaSource>> {
        Ok(Box::new(std::fs::File::open(&self.path)?))
    }
}

impl Track for DemoTrack {
    fn uid(&self) -> &str {
        &self.uid
    }
    fn duration_ms(&self) -> u64 {
        4_000
    }
    fn replay_gain(&self) -> ReplayGainAdjustment {
        ReplayGainAdjustment::default()
    }
    fn album_uid(&self) -> Option<&str> {
        None
    }
}

struct DemoHost;

impl PlaybackHost<DemoTrack> for DemoHost {
    fn library_ready(&self) -> bool {
        true
    }
    fn resolve_track(&self, _uid: &str) -> Option<Arc<DemoTrack>> {
        None
    }
    fn resolve_parent(&self, _uid: &str) -> Option<Parent> {
        None
    }
    fn shuffle_all(&self) -> Option<PlaybackCommand<DemoTrack>> {
        None
    }
    fn open_uri(&self, _uri: &str, _shuffled: bool) -> Option<PlaybackCommand<DemoTrack>> {
        None
    }
}

struct Listener;

impl PlaybackListener<DemoTrack> for Listener {
    fn on_progression_changed(&self, p: Progression) {
        log::info!("DEMO: progression playing={} advancing={} pos={}ms", p.is_playing, p.is_advancing, p.init_position_ms);
        set_status(format!("{} at {} ms", if p.is_playing { "Playing" } else { "Paused" }, p.init_position_ms));
    }
    fn on_audio_effect_session(&self, open: bool, id: Option<i32>) {
        if let Some(id) = id {
            let _ = broadcast_audio_effect_session(open, id);
        }
    }
    fn on_playback_error(&self, uid: &str, message: &str) {
        log::error!("DEMO: playback error {uid}: {message}");
        set_status(format!("Error: {message}"));
    }
    fn on_session_ended(&self) {
        log::info!("DEMO: session ended");
    }
}

struct Player {
    manager: PlaybackStateManager<DemoTrack>,
    focus: AudioFocus,
    _noisy: Mutex<Option<Receiver>>,
}

struct FocusTarget(PlaybackStateManager<DemoTrack>);

impl FocusPlayer for FocusTarget {
    fn is_playing(&self) -> bool {
        self.0.progression().is_playing
    }
    fn set_playing(&self, playing: bool) {
        log::info!("DEMO: focus → set_playing({playing})");
        self.0.set_playing(playing);
    }
    fn set_focus_volume(&self, volume: f32) {
        log::info!("DEMO: focus → volume {volume}");
        self.0.set_volume(volume);
    }
}

fn player() -> &'static Player {
    static PLAYER: OnceLock<Player> = OnceLock::new();
    PLAYER.get_or_init(|| {
        let sink = AudioTrackSink::new().expect("AudioTrackSink");
        log::info!("DEMO: audio session id {}", sink.session_id());
        let config = PlaybackConfig { fallback_decoder: Some(Arc::new(MediaCodecDecoder::new())), ..Default::default() };
        let manager = PlaybackStateManager::new(Box::new(sink), Arc::new(DemoHost), config);
        manager.add_listener(Arc::new(Listener));
        let focus = AudioFocus::new(Arc::new(FocusTarget(manager.clone())));
        let m = manager.clone();
        let noisy = on_becoming_noisy(move || {
            log::info!("DEMO: becoming noisy → pause");
            m.set_playing(false);
        })
        .ok();
        Player { manager, focus, _noisy: Mutex::new(noisy) }
    })
}

impl Player {
    fn play_file(&self, name: &str) {
        let path = files_dir().join(name);
        if !path.exists() {
            set_status(format!("{name} not ready"));
            return;
        }
        if !self.focus.request() {
            set_status("Audio focus denied".into());
            return;
        }
        let track = Arc::new(DemoTrack::new(&path));
        self.manager.play(PlaybackCommand { song: Some(track.clone()), parent: None, queue: vec![track], shuffled: false });
        log::info!("DEMO: play {name}");
    }

    fn toggle(&self) {
        let playing = self.manager.progression().is_playing;
        if playing {
            self.focus.on_user_pause();
            self.manager.set_playing(false);
        } else if self.focus.request() {
            self.manager.set_playing(true);
        }
    }
}
