//! [`AudioTrackSink`]: `playback`'s [`AudioSink`] on `android.media.AudioTrack`.

use std::cell::RefCell;
use std::time::Duration;

use jni::JNIEnv;
use jni::objects::{GlobalRef, JFloatArray, JMethodID, JShortArray, JValue};
use jni::signature::{Primitive, ReturnType};
use jni::sys::jvalue;
use playback::{AudioSink, SinkError, SinkFormat};

use crate::rt::{self, JResult, with_env};

/// Frames per JNI write call (and size of the reusable Java array).
const CHUNK_FRAMES: usize = 2048;
/// Target `AudioTrack` buffer duration (at least; 4× the minimum buffer if that's larger). It is
/// filled in one go and then left alone until half of it was played, so with the screen off the
/// processor wakes about twice a second; the other half is the margin against decode/IO stalls.
/// Pause, seek and volume changes act on the track directly, so the size adds no latency to them.
const BUFFER_DURATION_MS: i64 = 1000;
/// Limits that target (not the 4× minimum) for formats with many channels or a high rate: the
/// buffer is shared memory of the audio server.
const MAX_BUFFER_BYTES: i64 = 2 << 20;

const ENCODING_PCM_16BIT: i32 = 2;
const ENCODING_PCM_FLOAT: i32 = 4;
const WRITE_NON_BLOCKING: i32 = 1;
const ERROR_DEAD_OBJECT: i32 = -6;

/// `AudioFormat.CHANNEL_OUT_*` mask for a WAVE-ordered channel count (`None` past 8 channels,
/// which the engine downmixes before they get here).
fn channel_mask(channels: u16) -> Option<i32> {
    const FL: i32 = 0x4;
    const FR: i32 = 0x8;
    const FC: i32 = 0x10;
    const LFE: i32 = 0x20;
    const BL: i32 = 0x40;
    const BR: i32 = 0x80;
    const BC: i32 = 0x400;
    const SL: i32 = 0x800;
    const SR: i32 = 0x1000;
    Some(match channels {
        // CHANNEL_OUT_MONO is defined as CHANNEL_OUT_FRONT_LEFT (0x4); AudioTrack
        // rejects a lone FRONT_CENTER mask.
        1 => FL,
        2 => FL | FR,
        3 => FL | FR | FC,
        4 => FL | FR | BL | BR,
        5 => FL | FR | FC | BL | BR,
        6 => FL | FR | FC | LFE | BL | BR,
        7 => FL | FR | FC | LFE | BC | SL | SR,
        8 => FL | FR | FC | LFE | BL | BR | SL | SR,
        _ => return None,
    })
}

struct Track {
    obj: GlobalRef,
    float: bool,
    channels: usize,
    /// `float[]` or `short[]` of `CHUNK_FRAMES * channels`.
    array: GlobalRef,
    write_float: JMethodID,
    write_short: JMethodID,
    head: JMethodID,
    buffer_frames: u64,
}

/// Monotonic 64-bit playback head built from `getPlaybackHeadPosition`'s wrapping 32 bits.
#[derive(Default)]
struct Head {
    last_raw: u32,
    /// Device frames played (since configure/flush), including padding.
    frames: u64,
}

struct State {
    track: Option<Track>,
    head: Head,
    /// Logical frames written (engine data).
    written: u64,
    /// Device frames written (engine data + silence padding).
    device_written: u64,
    /// Silence padding segments `[start, end)` in device frames.
    padding: Vec<(u64, u64)>,
    /// Padding still to write after a drain hint.
    pad_remaining: u64,
    /// Device frames carried over from a dead track that was recreated.
    head_offset: u64,
    playing: bool,
    last_played: u64,
}

/// An [`AudioSink`] writing to an `AudioTrack` (streaming mode, `USAGE_MEDIA` /
/// `CONTENT_TYPE_MUSIC`), in float PCM (16-bit PCM if float is refused), with a fixed audio
/// session id for external equalizers.
///
/// See the [`AudioSink`] contract for the semantics; notes on this implementation:
/// * `write` never blocks; `refill_after` lets a full buffer run down to half.
/// * `drain` appends silence after the last samples (lazily, as buffer space frees up) so the
///   mixer plays out the final partial period, instead of `stop()` (whose head-position
///   reset behaviour differs between devices). The silence is excluded from
///   `played_frames`.
/// * A dead track (`ERROR_DEAD_OBJECT`, e.g. audio server restart) is recreated transparently.
pub struct AudioTrackSink {
    session_id: i32,
    format: Option<SinkFormat>,
    volume: f32,
    state: RefCell<State>,
    scratch16: Vec<i16>,
}

// SAFETY: only used from the engine thread; RefCell is never shared.
unsafe impl Send for AudioTrackSink {}

impl AudioTrackSink {
    /// Creates the sink and allocates its audio session id
    /// (`AudioManager.generateAudioSessionId()`). Any thread.
    pub fn new() -> Result<Self, SinkError> {
        let session_id = with_env(|env| {
            let am = rt::system_service(env, "audio")?;
            env.call_method(&am, "generateAudioSessionId", "()I", &[])?.i()
        })
        .map_err(|e| SinkError(format!("generateAudioSessionId: {e}")))?;
        Ok(Self {
            session_id,
            format: None,
            volume: 1.0,
            state: RefCell::new(State {
                track: None,
                head: Head::default(),
                written: 0,
                device_written: 0,
                padding: Vec::new(),
                pad_remaining: 0,
                head_offset: 0,
                playing: false,
                last_played: 0,
            }),
            scratch16: Vec::new(),
        })
    }

    /// The audio session id (stable for the sink's lifetime).
    pub fn session_id(&self) -> i32 {
        self.session_id
    }
}

/// Creates the track, float first, then 16-bit PCM. Each attempt is independent: any refusal
/// (a `null`/uninitialized track, or an exception from `build()` *or* from a builder setter such
/// as `setSampleRate` / `setSessionId`) moves on to the next.
fn create_track_any(env: &mut JNIEnv, format: SinkFormat, session_id: i32, prefer_float: bool) -> Option<Track> {
    let attempts: &[bool] = if prefer_float { &[true, false] } else { &[false] };
    for &float in attempts {
        let r = env.with_local_frame(32, |env| create_track(env, format, session_id, float));
        match r {
            Ok(Some(t)) => return Some(t),
            Ok(None) => log::warn!("{} AudioTrack refused for {format:?}", if float { "float" } else { "16-bit" }),
            Err(e) => rt::log_error(env, &format!("creating a {} AudioTrack for {format:?}", if float { "float" } else { "16-bit" }), &e),
        }
    }
    None
}

fn create_track(env: &mut JNIEnv, format: SinkFormat, session_id: i32, float: bool) -> JResult<Option<Track>> {
    let encoding = if float { ENCODING_PCM_FLOAT } else { ENCODING_PCM_16BIT };
    let Some(mask) = channel_mask(format.channels) else {
        log::warn!("no AudioTrack channel mask for {} channels", format.channels);
        return Ok(None);
    };
    let rate = format.sample_rate as i32;
    let attrs = env.new_object("android/media/AudioAttributes$Builder", "()V", &[])?;
    env.call_method(&attrs, "setUsage", "(I)Landroid/media/AudioAttributes$Builder;", &[JValue::Int(1 /* USAGE_MEDIA */)])?;
    env.call_method(&attrs, "setContentType", "(I)Landroid/media/AudioAttributes$Builder;", &[JValue::Int(2 /* MUSIC */)])?;
    let attrs = env.call_method(&attrs, "build", "()Landroid/media/AudioAttributes;", &[])?.l()?;
    let fmt = env.new_object("android/media/AudioFormat$Builder", "()V", &[])?;
    env.call_method(&fmt, "setEncoding", "(I)Landroid/media/AudioFormat$Builder;", &[JValue::Int(encoding)])?;
    env.call_method(&fmt, "setSampleRate", "(I)Landroid/media/AudioFormat$Builder;", &[JValue::Int(rate)])?;
    env.call_method(&fmt, "setChannelMask", "(I)Landroid/media/AudioFormat$Builder;", &[JValue::Int(mask)])?;
    let fmt = env.call_method(&fmt, "build", "()Landroid/media/AudioFormat;", &[])?.l()?;
    let min = env
        .call_static_method("android/media/AudioTrack", "getMinBufferSize", "(III)I", &[JValue::Int(rate), JValue::Int(mask), JValue::Int(encoding)])?
        .i()?;
    if min <= 0 {
        log::warn!("AudioTrack.getMinBufferSize({rate}, {mask:#x}, {encoding}) = {min}");
        return Ok(None);
    }
    let frame_bytes = format.channels as i64 * if float { 4 } else { 2 };
    let target = (rate as i64 * BUFFER_DURATION_MS / 1000).min(MAX_BUFFER_BYTES / frame_bytes) * frame_bytes;
    let bytes = target.max(min as i64 * 4).min(i32::MAX as i64) as i32;
    let b = env.new_object("android/media/AudioTrack$Builder", "()V", &[])?;
    env.call_method(&b, "setAudioAttributes", "(Landroid/media/AudioAttributes;)Landroid/media/AudioTrack$Builder;", &[JValue::Object(&attrs)])?;
    env.call_method(&b, "setAudioFormat", "(Landroid/media/AudioFormat;)Landroid/media/AudioTrack$Builder;", &[JValue::Object(&fmt)])?;
    env.call_method(&b, "setBufferSizeInBytes", "(I)Landroid/media/AudioTrack$Builder;", &[JValue::Int(bytes)])?;
    env.call_method(&b, "setTransferMode", "(I)Landroid/media/AudioTrack$Builder;", &[JValue::Int(1 /* MODE_STREAM */)])?;
    env.call_method(&b, "setSessionId", "(I)Landroid/media/AudioTrack$Builder;", &[JValue::Int(session_id)])?;
    let track = match env.call_method(&b, "build", "()Landroid/media/AudioTrack;", &[]).and_then(|v| v.l()) {
        Ok(t) => t,
        Err(e) => {
            rt::log_error(env, "AudioTrack.Builder.build", &e);
            return Ok(None);
        }
    };
    if env.call_method(&track, "getState", "()I", &[])?.i()? != 1 {
        env.call_method(&track, "release", "()V", &[])?;
        return Ok(None);
    }
    let class = rt::class(env, "android/media/AudioTrack")?;
    let class = rt::as_class(&class);
    let n = (CHUNK_FRAMES * format.channels as usize) as i32;
    let array = if float { env.new_float_array(n)?.into() } else { jni::objects::JObject::from(env.new_short_array(n)?) };
    let buffer_frames = if rt::sdk_int() >= 24 {
        env.call_method(&track, "getBufferSizeInFrames", "()I", &[])?.i()?.max(0) as u64
    } else {
        (bytes as i64 / frame_bytes) as u64
    };
    Ok(Some(Track {
        float,
        channels: format.channels as usize,
        write_float: env.get_method_id(class, "write", "([FIII)I")?,
        write_short: env.get_method_id(class, "write", "([SIII)I")?,
        head: env.get_method_id(class, "getPlaybackHeadPosition", "()I")?,
        array: env.new_global_ref(array)?,
        obj: env.new_global_ref(track)?,
        buffer_frames,
    }))
}

fn release(env: &mut JNIEnv, t: &Track) {
    let _ = env.call_method(t.obj.as_obj(), "release", "()V", &[]);
    let _ = rt::take_exception(env);
}

impl Track {
    fn raw_head(&self, env: &mut JNIEnv) -> JResult<u32> {
        Ok(unsafe { env.call_method_unchecked(self.obj.as_obj(), self.head, ReturnType::Primitive(Primitive::Int), &[])?.i()? } as u32)
    }

    /// Writes interleaved samples (whole frames, ≤ CHUNK_FRAMES); returns frames accepted or a
    /// negative AudioTrack error.
    fn write(&self, env: &mut JNIEnv, samples: &[f32], scratch16: &mut Vec<i16>) -> JResult<i32> {
        let n = samples.len() as i32;
        let r = if self.float {
            let arr = <&JFloatArray>::from(self.array.as_obj());
            env.set_float_array_region(arr, 0, samples)?;
            unsafe {
                env.call_method_unchecked(
                    self.obj.as_obj(),
                    self.write_float,
                    ReturnType::Primitive(Primitive::Int),
                    &[jvalue { l: self.array.as_obj().as_raw() }, jvalue { i: 0 }, jvalue { i: n }, jvalue { i: WRITE_NON_BLOCKING }],
                )?
                .i()?
            }
        } else {
            scratch16.clear();
            scratch16.extend(samples.iter().map(|s| (s.clamp(-1.0, 1.0) * 32767.0) as i16));
            let arr = <&JShortArray>::from(self.array.as_obj());
            env.set_short_array_region(arr, 0, scratch16)?;
            unsafe {
                env.call_method_unchecked(
                    self.obj.as_obj(),
                    self.write_short,
                    ReturnType::Primitive(Primitive::Int),
                    &[jvalue { l: self.array.as_obj().as_raw() }, jvalue { i: 0 }, jvalue { i: n }, jvalue { i: WRITE_NON_BLOCKING }],
                )?
                .i()?
            }
        };
        Ok(if r < 0 { r } else { r / self.channels as i32 })
    }
}

impl State {
    fn update_head(&mut self, env: &mut JNIEnv) {
        let Some(t) = &self.track else { return };
        if let Ok(raw) = t.raw_head(env) {
            let delta = raw.wrapping_sub(self.head.last_raw);
            if delta < 0x8000_0000 {
                self.head.frames += delta as u64;
            }
            self.head.last_raw = raw;
        } else {
            let _ = rt::take_exception(env);
        }
    }

    fn reset_counters(&mut self, env: &mut JNIEnv) {
        self.written = 0;
        self.device_written = 0;
        self.padding.clear();
        self.pad_remaining = 0;
        self.head_offset = 0;
        self.last_played = 0;
        self.head = Head::default();
        if let Some(t) = &self.track {
            self.head.last_raw = t.raw_head(env).unwrap_or(0);
        }
    }

    /// Logical frames played.
    fn played(&mut self, env: &mut JNIEnv) -> u64 {
        self.update_head(env);
        let device = (self.head.frames + self.head_offset).min(self.device_written);
        let padding: u64 = self.padding.iter().map(|&(s, e)| device.min(e).saturating_sub(s)).sum();
        let played = device.saturating_sub(padding).min(self.written).max(self.last_played);
        self.last_played = played;
        played
    }

    /// Writes pending drain padding (non-blocking).
    fn pad(&mut self, env: &mut JNIEnv, scratch16: &mut Vec<i16>) {
        while self.pad_remaining > 0 {
            let Some(t) = &self.track else { return };
            let frames = (self.pad_remaining as usize).min(CHUNK_FRAMES);
            let zeros = vec![0f32; frames * t.channels];
            match t.write(env, &zeros, scratch16) {
                Ok(n) if n > 0 => {
                    let n = n as u64;
                    let start = self.device_written;
                    match self.padding.last_mut() {
                        Some(last) if last.1 == start => last.1 += n,
                        _ => self.padding.push((start, start + n)),
                    }
                    self.device_written += n;
                    self.pad_remaining -= n;
                }
                _ => {
                    let _ = rt::take_exception(env);
                    return;
                }
            }
        }
    }
}

impl AudioSink for AudioTrackSink {
    fn configure(&mut self, format: SinkFormat) -> Result<(), SinkError> {
        let session = self.session_id;
        let volume = self.volume;
        let state = self.state.get_mut();
        with_env(|env| {
            if let Some(old) = state.track.take() {
                release(env, &old);
            }
            let Some(track) = create_track_any(env, format, session, true) else {
                return Err(jni::errors::Error::NullPtr("AudioTrack creation failed"));
            };
            env.call_method(track.obj.as_obj(), "setVolume", "(F)I", &[JValue::Float(volume)])?;
            log::info!(
                "AudioTrack configured: {} Hz, {} ch, {}, buffer {} frames, session {session}",
                format.sample_rate,
                format.channels,
                if track.float { "float" } else { "pcm16" },
                track.buffer_frames
            );
            state.track = Some(track);
            state.playing = false;
            state.reset_counters(env);
            Ok(())
        })
        .map_err(|e| SinkError(format!("configure {format:?}: {e}")))?;
        self.format = Some(format);
        Ok(())
    }

    fn write(&mut self, samples: &[f32]) -> Result<usize, SinkError> {
        let format = self.format.ok_or_else(|| SinkError("not configured".into()))?;
        let ch = format.channels as usize;
        let total = samples.len() / ch;
        let session = self.session_id;
        let volume = self.volume;
        let scratch16 = &mut self.scratch16;
        let state = self.state.get_mut();
        // New data after a drain hint: stop padding.
        state.pad_remaining = 0;
        let mut done = 0usize;
        let r = with_env(|env| {
            while done < total {
                let Some(t) = &state.track else { return Err(jni::errors::Error::NullPtr("no AudioTrack")) };
                let chunk = (total - done).min(CHUNK_FRAMES);
                let n = t.write(env, &samples[done * ch..(done + chunk) * ch], scratch16)?;
                if n == ERROR_DEAD_OBJECT {
                    log::warn!("AudioTrack died; recreating it");
                    // Remember how far it got (what `played_frames` reports if no new track can
                    // be made, so the engine resumes from the audible position).
                    let _ = state.played(env);
                    let old = state.track.take().unwrap();
                    release(env, &old);
                    let device_written = state.device_written;
                    let Some(t) = create_track_any(env, format, session, old.float) else {
                        // The engine rebuilds the output (configure) after a backoff.
                        return Err(jni::errors::Error::NullPtr("the dead AudioTrack could not be recreated"));
                    };
                    env.call_method(t.obj.as_obj(), "setVolume", "(F)I", &[JValue::Float(volume)])?;
                    state.head = Head { last_raw: t.raw_head(env).unwrap_or(0), frames: 0 };
                    // Whatever the dead track had not played is lost: count it as played.
                    state.head_offset = device_written;
                    if state.playing {
                        env.call_method(t.obj.as_obj(), "play", "()V", &[])?;
                    }
                    state.track = Some(t);
                    break;
                }
                if n < 0 {
                    if done > 0 {
                        break;
                    }
                    // Persistent errors (ERROR_INVALID_OPERATION, ERROR_BAD_VALUE...) would
                    // otherwise be retried every few ms forever; let the engine rebuild the
                    // output with a backoff instead.
                    return Err(jni::errors::Error::NullPtr("AudioTrack.write failed"));
                }
                let n = n as usize;
                done += n;
                state.written += n as u64;
                state.device_written += n as u64;
                if n < chunk {
                    // Buffer full: see `refill_after`.
                    break;
                }
            }
            Ok(())
        });
        r.map_err(|e| SinkError(format!("write: {e}")))?;
        Ok(done)
    }

    fn refill_after(&self) -> Duration {
        const SOON: Duration = Duration::from_millis(10);
        let (mut state, Some(format)) = (self.state.borrow_mut(), self.format) else { return SOON };
        let Some(half) = state.track.as_ref().map(|t| t.buffer_frames / 2) else { return SOON };
        let _ = with_env(|env| {
            state.update_head(env);
            Ok(())
        });
        let queued = state.device_written.saturating_sub(state.head.frames + state.head_offset);
        Duration::from_secs_f64(queued.saturating_sub(half) as f64 / format.sample_rate as f64).max(SOON)
    }

    fn play(&mut self) {
        let state = self.state.get_mut();
        if let Some(t) = &state.track {
            let obj = t.obj.clone();
            let _ = with_env(|env| env.call_method(obj.as_obj(), "play", "()V", &[]).map(|_| ()));
            state.playing = true;
        }
    }

    fn pause(&mut self) {
        let state = self.state.get_mut();
        if let Some(t) = &state.track {
            let obj = t.obj.clone();
            let _ = with_env(|env| {
                state.update_head(env);
                env.call_method(obj.as_obj(), "pause", "()V", &[]).map(|_| ())
            });
            state.playing = false;
        }
    }

    fn flush(&mut self) {
        let state = self.state.get_mut();
        let _ = with_env(|env| {
            if let Some(t) = &state.track {
                env.call_method(t.obj.as_obj(), "flush", "()V", &[])?;
            }
            state.reset_counters(env);
            Ok(())
        });
    }

    fn drain(&mut self) {
        let scratch16 = &mut self.scratch16;
        let state = self.state.get_mut();
        let Some(t) = &state.track else { return };
        // A buffer's worth of silence pushes the last partial mixer period out.
        state.pad_remaining = t.buffer_frames.max(CHUNK_FRAMES as u64);
        let _ = with_env(|env| {
            state.pad(env, scratch16);
            Ok(())
        });
    }

    fn played_frames(&self) -> u64 {
        let mut state = self.state.borrow_mut();
        if state.track.is_none() {
            // Dead and not recreated: keep the counter monotonic (what was played before).
            return state.last_played;
        }
        let mut scratch16 = Vec::new();
        with_env(|env| {
            if state.pad_remaining > 0 {
                state.pad(env, &mut scratch16);
            }
            Ok(state.played(env))
        })
        .unwrap_or(state.last_played)
    }

    fn set_volume(&mut self, volume: f32) -> bool {
        self.volume = volume;
        let state = self.state.get_mut();
        if let Some(t) = &state.track {
            let obj = t.obj.clone();
            let _ = with_env(|env| env.call_method(obj.as_obj(), "setVolume", "(F)I", &[JValue::Float(volume)]).map(|_| ()));
        }
        true
    }

    fn audio_session_id(&self) -> Option<i32> {
        Some(self.session_id)
    }
}

impl Drop for AudioTrackSink {
    fn drop(&mut self) {
        if let Some(t) = self.state.get_mut().track.take() {
            let _ = with_env(|env| {
                release(env, &t);
                Ok(())
            });
        }
    }
}
