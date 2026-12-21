//! On-device test app for `coverture-android`: a Slint UI in `MainActivity` (and a second window
//! in `LockscreenActivity`), tone playback through the playback engine + `AudioTrackSink`, and
//! a self-test of the `MediaCodec` fallback decoder on an Opus file encoded on the device.
//!
//! Everything interesting is logged under the `Coverture` logcat tag with a `DEMO:` prefix.

#![cfg(target_os = "android")]

mod media;

use std::cell::OnceCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex, OnceLock};

use coverture_android::audio::{AudioFocus, AudioTrackSink, FocusPlayer, MediaCodecDecoder, broadcast_audio_effect_session, on_becoming_noisy};
use coverture_android::callbacks::{JavaProxy, Receiver};
use coverture_android::components::{Activity, ActivityHooks, ActivityKind, Components, set_components};
use coverture_android::jni::JNIEnv;
use coverture_android::jni::objects::{JObject, JValue};
use coverture_android::rt;
use playback::{
    FallbackDecoder, MediaSource, Parent, PlaybackCommand, PlaybackConfig, PlaybackHost, PlaybackListener,
    PlaybackStateManager, Progression, ReplayGainAdjustment, Track, TrackMedia,
};
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};

slint::slint! {
    #[edition = "1.19"]
    import { Button, LineEdit, ListView, CheckBox, Palette } from "std-widgets.slint";

    export struct Row { title: string, subtitle: string, color: color, image: image }

    export component DemoWindow inherits Window {
        in property <string> heading: "Coverture Android demo";
        in property <[Row]> rows;
        in-out property <string> status: "Idle";
        in-out property <string> typed;
        in-out property <bool> animate: true;
        in property <bool> second-window: false;
        callback play-wav();
        callback play-opus();
        callback toggle();
        callback open-second();
        callback focus-test();
        callback row-clicked(int);

        background: Palette.background;

        VerticalLayout {
            padding-top: root.safe-area-insets.top + 8px;
            padding-bottom: max(root.safe-area-insets.bottom, root.virtual-keyboard-size.height) + 8px;
            padding-left: root.safe-area-insets.left + 8px;
            padding-right: root.safe-area-insets.right + 8px;
            spacing: 8px;

            Text { text: root.heading; font-size: 22px; font-weight: 700; color: Palette.foreground; }
            Text { text: "Unicode: Ελληνικά · Русский · 日本語 · 한국어 · العربية · हिन्दी"; color: Palette.foreground; wrap: word-wrap; }

            if !root.second-window: HorizontalLayout {
                spacing: 8px;
                Button { text: "Play WAV"; clicked => { root.play-wav(); } }
                Button { text: "Play Opus"; clicked => { root.play-opus(); } }
                Button { text: "Play/Pause"; clicked => { root.toggle(); } }
            }
            HorizontalLayout {
                spacing: 8px;
                if !root.second-window: Button { text: "2nd window"; clicked => { root.open-second(); } }
                if !root.second-window: Button { text: "Focus test"; clicked => { root.focus-test(); } }
                CheckBox { text: "Animate"; checked <=> root.animate; }
            }
            LineEdit { placeholder-text: "Type here"; text <=> root.typed; }
            Text { text: "Typed: " + root.typed; color: Palette.foreground; }
            Text { text: root.status; color: Palette.foreground; wrap: word-wrap; }

            Rectangle {
                height: 36px;
                border-radius: 6px;
                background: Palette.alternate-background;
                Rectangle {
                    property <float> phase: root.animate ? animation-tick() / 1000ms : 0;
                    width: 36px; height: 36px; border-radius: 18px;
                    x: (parent.width - self.width) * (1 + Math.sin(self.phase * 180deg)) / 2;
                    background: hsv(Math.mod(self.phase * 60, 360), 0.8, 0.9);
                }
            }

            ListView {
                vertical-stretch: 1;
                for row[i] in root.rows: TouchArea {
                    height: 64px;
                    clicked => { root.row-clicked(i); }
                    HorizontalLayout {
                        padding: 6px;
                        spacing: 10px;
                        Rectangle { width: 52px; background: row.color; border-radius: 8px; }
                        Image { width: 52px; source: row.image; image-fit: cover; }
                        VerticalLayout {
                            alignment: center;
                            Text { text: row.title; color: Palette.foreground; font-size: 16px; }
                            Text { text: row.subtitle; color: Palette.foreground; opacity: 0.7; }
                        }
                    }
                }
            }
        }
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
    static MAIN_UI: OnceCell<DemoWindow> = const { OnceCell::new() };
    static SECOND_UI: OnceCell<DemoWindow> = const { OnceCell::new() };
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
    let _ = slint::invoke_from_event_loop(move || {
        MAIN_UI.with(|c| {
            if let Some(ui) = c.get() {
                ui.set_status(text.into());
            }
        })
    });
}

fn thumbnail(seed: u32) -> slint::Image {
    let mut buf = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::new(64, 64);
    let (w, _h) = (buf.width(), buf.height());
    for (i, px) in buf.make_mut_slice().iter_mut().enumerate() {
        let (x, y) = (i as u32 % w, i as u32 / w);
        *px = slint::Rgba8Pixel {
            r: ((x * 4 + seed * 37) % 256) as u8,
            g: ((y * 4 + seed * 91) % 256) as u8,
            b: (((x ^ y) * 4 + seed * 13) % 256) as u8,
            a: 255,
        };
    }
    slint::Image::from_rgba8(buf)
}

fn create_ui(kind: ActivityKind) -> DemoWindow {
    let ui = DemoWindow::new().expect("creating the Slint window");
    let thumbs: Vec<slint::Image> = (0..8).map(thumbnail).collect();
    let rows: Vec<Row> = (0..200)
        .map(|i| Row {
            title: SharedString::from(format!("Row {i}")),
            subtitle: SharedString::from(format!("Subtitle with some text · item #{i}")),
            color: slint::Color::from_rgb_u8((i * 53 % 256) as u8, (i * 97 % 256) as u8, (i * 151 % 256) as u8),
            image: thumbs[i % thumbs.len()].clone(),
        })
        .collect();
    ui.set_rows(ModelRc::new(VecModel::from(rows)));
    if kind == ActivityKind::Lockscreen {
        ui.set_heading("Second window (LockscreenActivity)".into());
        ui.set_second_window(true);
    }
    let weak = ui.as_weak();
    ui.on_row_clicked(move |i| {
        if let Some(ui) = weak.upgrade() {
            let title = ui.get_rows().row_data(i as usize).map(|r| r.title.to_string()).unwrap_or_default();
            ui.set_status(format!("Clicked {title}").into());
            log::info!("DEMO: row clicked {i}");
        }
    });
    ui.on_play_wav(|| player().play_file("tone.wav"));
    ui.on_play_opus(|| player().play_file("tone_ref.opus"));
    ui.on_toggle(|| player().toggle());
    ui.on_focus_test(focus_steal_test);
    ui.on_open_second(|| {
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
    });
    ui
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
            if let Err(e) = coverture_android::ui::set_content(env, activity, ui.window()) {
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
