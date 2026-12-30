//! The platform audio output abstraction ([`AudioSink`]) and in-process sinks for tests and
//! headless use ([`NullSink`], [`CaptureSink`]).

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The PCM format the engine writes: interleaved 32-bit float samples in `[-1, 1]`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SinkFormat {
    /// Frames per second.
    pub sample_rate: u32,
    /// Interleaved channels per frame (symphonia/WAVE channel order: FL, FR, FC, LFE, ...).
    pub channels: u16,
}

/// An error reported by an [`AudioSink`].
#[derive(Debug, Clone)]
pub struct SinkError(pub String);

impl std::fmt::Display for SinkError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "audio sink error: {}", self.0)
    }
}

impl std::error::Error for SinkError {}

/// A platform audio output. Owned and driven exclusively by the engine's thread.
///
/// # Contract (what the Android `AudioTrack` sink must do)
///
/// * **Clock**: [`played_frames`](Self::played_frames) is the number of frames actually rendered
///   (the playback head, `AudioTrack.getPlaybackHeadPosition()`, extended from its wrapping
///   32-bit value to 64 bits) since the last [`configure`](Self::configure) or
///   [`flush`](Self::flush). It must be monotonic, must stop while paused, must never exceed the
///   number of frames written, and must keep advancing after [`drain`](Self::drain) until all
///   written frames are played. The engine derives the reported position, track transitions
///   (gapless boundaries) and end-of-queue from it, so its accuracy is the position accuracy.
/// * **configure** (`AudioTrack` creation, `ENCODING_PCM_FLOAT`, `CONTENT_TYPE_MUSIC`/`USAGE_MEDIA`):
///   called before the first write and whenever the stream format changes (only after the engine
///   observed a fully drained sink). Discards any pending data, leaves the sink **paused**, and
///   resets both the written and played counters to 0. Keep the same audio session id across
///   reconfigurations (create the session id once with `AudioManager.generateAudioSessionId()`)
///   so external equalizers stay attached.
/// * **write**: only called while playing. Accepts interleaved `f32` samples (a whole number of
///   frames) and returns how many *frames* were accepted: a partial count, or 0, when it is full.
///   It may block a little for space, but not for much longer than ~50 ms: commands wait meanwhile.
/// * **refill_after** (optional): asked after a write that accepted nothing: how long the engine
///   may sleep before it writes again. A sink with a big buffer lets it run down to about half, so
///   that the processor sleeps in between instead of topping it up all the time. The engine wakes
///   earlier for commands and for item boundaries.
/// * **play / pause**: start/stop rendering; pausing must keep pending data (`AudioTrack.pause()`).
/// * **flush**: called while paused; discards pending data and resets the counters to 0
///   (`AudioTrack.flush()`).
/// * **drain**: a hint that no more data follows for now (end of queue, before a format change, or
///   before a "pause on repeat"); pending data must still be played out completely. `AudioTrack`
///   only guarantees that after `stop()` (which plays out pending data in streaming mode); if you
///   use `stop()`, keep reporting a continuous `played_frames` and accept a later `play()`/
///   `flush()`/`configure()`.
/// * **set_volume** (optional): hardware volume for ducking (`AudioTrack.setVolume`). Return
///   `true` if supported; otherwise the engine scales samples in software.
/// * **audio_session_id** (optional): the `AudioTrack` session id, broadcast to equalizer apps.
pub trait AudioSink: Send {
    /// (Re)configure for `format`. See the trait docs.
    fn configure(&mut self, format: SinkFormat) -> Result<(), SinkError>;
    /// Write interleaved samples; returns the number of frames accepted. See the trait docs.
    fn write(&mut self, samples: &[f32]) -> Result<usize, SinkError>;
    /// How long to leave a full sink alone. See the trait docs.
    fn refill_after(&self) -> Duration {
        Duration::from_millis(2)
    }
    /// Start or resume rendering.
    fn play(&mut self);
    /// Pause rendering, keeping pending data.
    fn pause(&mut self);
    /// Discard pending data and reset the counters (called while paused).
    fn flush(&mut self);
    /// Hint that no more data follows for now; pending data must be played out.
    fn drain(&mut self) {}
    /// Frames rendered since the last configure/flush. See the trait docs.
    fn played_frames(&self) -> u64;
    /// Set a hardware volume in `[0, 1]`. Returns `false` if unsupported (the default), in which
    /// case the engine applies the volume in software.
    fn set_volume(&mut self, _volume: f32) -> bool {
        false
    }
    /// The audio session id, for external audio effects (Android only).
    fn audio_session_id(&self) -> Option<i32> {
        None
    }
}

/// A simulated output device clock: renders at `speed` × real time from a buffer of
/// `capacity_frames` (or instantly if `speed` is infinite).
#[derive(Debug, Clone, Copy)]
struct SimDevice {
    format: Option<SinkFormat>,
    written: u64,
    played: u64,
    playing: bool,
    last_update: Instant,
    /// Fractional frames carried between updates.
    carry: f64,
    speed: f64,
    capacity: Duration,
}

impl SimDevice {
    fn new(speed: f64, capacity: Duration) -> Self {
        Self {
            format: None,
            written: 0,
            played: 0,
            playing: false,
            last_update: Instant::now(),
            carry: 0.0,
            speed,
            capacity,
        }
    }

    fn update(&mut self) {
        let now = Instant::now();
        if self.playing {
            if self.speed.is_infinite() {
                self.played = self.written;
            } else if let Some(f) = self.format {
                let elapsed = now.duration_since(self.last_update).as_secs_f64();
                let frames = elapsed * f.sample_rate as f64 * self.speed + self.carry;
                let whole = frames.floor();
                self.carry = frames - whole;
                self.played = (self.played + whole as u64).min(self.written);
                if self.played == self.written {
                    self.carry = 0.0;
                }
            }
        }
        self.last_update = now;
    }

    fn capacity_frames(&self) -> u64 {
        match self.format {
            Some(f) if self.speed.is_finite() => {
                ((self.capacity.as_secs_f64() * f.sample_rate as f64) as u64).max(1)
            }
            _ => u64::MAX,
        }
    }

    /// How many frames can be written now, waiting (sleeping) up to ~20 ms for space.
    fn wait_space(&mut self) -> u64 {
        for _ in 0..4 {
            self.update();
            let free = self.capacity_frames().saturating_sub(self.written - self.played);
            if free > 0 || !self.playing {
                return free;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        0
    }
}

/// A sink that discards audio, optionally pacing itself like a real device.
pub struct NullSink {
    dev: SimDevice,
}

impl NullSink {
    /// A sink that "plays" everything instantly (the head jumps to the written position). Useful
    /// for fast headless tests.
    pub fn instant() -> Self {
        Self { dev: SimDevice::new(f64::INFINITY, Duration::ZERO) }
    }

    /// A sink that renders at `speed` × real time with a `buffer` of latency (e.g. `1.0` and
    /// 200 ms to imitate an `AudioTrack`).
    pub fn realtime(speed: f64, buffer: Duration) -> Self {
        Self { dev: SimDevice::new(speed, buffer) }
    }
}

impl AudioSink for NullSink {
    fn configure(&mut self, format: SinkFormat) -> Result<(), SinkError> {
        self.dev.format = Some(format);
        self.dev.written = 0;
        self.dev.played = 0;
        self.dev.playing = false;
        Ok(())
    }

    fn write(&mut self, samples: &[f32]) -> Result<usize, SinkError> {
        let format = self.dev.format.ok_or_else(|| SinkError("not configured".into()))?;
        let frames = (samples.len() / format.channels as usize) as u64;
        let n = frames.min(self.dev.wait_space());
        self.dev.written += n;
        self.dev.update();
        Ok(n as usize)
    }

    fn play(&mut self) {
        self.dev.update();
        self.dev.playing = true;
        self.dev.update();
    }

    fn pause(&mut self) {
        self.dev.update();
        self.dev.playing = false;
    }

    fn flush(&mut self) {
        self.dev.written = 0;
        self.dev.played = 0;
        self.dev.carry = 0.0;
    }

    fn played_frames(&self) -> u64 {
        // `update` needs `&mut`; advance a copy of the simulated clock.
        let mut copy = self.dev;
        copy.update();
        copy.played
    }
}

/// Something that happened to a [`CaptureSink`].
#[derive(Clone, Debug, PartialEq)]
pub enum CaptureEvent {
    /// The sink was configured.
    Configure(SinkFormat),
    /// Pending data was flushed (the next samples are discontinuous).
    Flush,
    /// `drain` was called.
    Drain,
    /// `play` was called.
    Play,
    /// `pause` was called.
    Pause,
}

/// Everything a [`CaptureSink`] received.
#[derive(Clone, Debug, Default)]
pub struct Capture {
    /// All accepted samples, in order, across configurations and flushes.
    pub samples: Vec<f32>,
    /// Control events with the sample offset (into `samples`) at which they happened.
    pub events: Vec<(usize, CaptureEvent)>,
}

impl Capture {
    /// The formats the sink was configured with, in order.
    pub fn formats(&self) -> Vec<SinkFormat> {
        self.events
            .iter()
            .filter_map(|(_, e)| match e {
                CaptureEvent::Configure(f) => Some(*f),
                _ => None,
            })
            .collect()
    }
}

/// A sink that records every sample written (for tests), with an optional real-time pace.
pub struct CaptureSink {
    dev: SimDevice,
    capture: Arc<Mutex<Capture>>,
}

impl CaptureSink {
    /// An instantly-consuming capturing sink, and a handle to inspect what it captured.
    pub fn instant() -> (Self, Arc<Mutex<Capture>>) {
        Self::with_device(SimDevice::new(f64::INFINITY, Duration::ZERO))
    }

    /// A capturing sink rendering at `speed` × real time with a `buffer` of latency.
    pub fn realtime(speed: f64, buffer: Duration) -> (Self, Arc<Mutex<Capture>>) {
        Self::with_device(SimDevice::new(speed, buffer))
    }

    fn with_device(dev: SimDevice) -> (Self, Arc<Mutex<Capture>>) {
        let capture = Arc::new(Mutex::new(Capture::default()));
        (Self { dev, capture: capture.clone() }, capture)
    }

    fn event(&self, e: CaptureEvent) {
        let mut c = self.capture.lock().unwrap_or_else(|e| e.into_inner());
        let at = c.samples.len();
        c.events.push((at, e));
    }
}

impl AudioSink for CaptureSink {
    fn configure(&mut self, format: SinkFormat) -> Result<(), SinkError> {
        self.dev.format = Some(format);
        self.dev.written = 0;
        self.dev.played = 0;
        self.dev.playing = false;
        self.event(CaptureEvent::Configure(format));
        Ok(())
    }

    fn write(&mut self, samples: &[f32]) -> Result<usize, SinkError> {
        let format = self.dev.format.ok_or_else(|| SinkError("not configured".into()))?;
        let ch = format.channels as usize;
        let frames = (samples.len() / ch) as u64;
        let n = frames.min(self.dev.wait_space());
        self.capture.lock().unwrap_or_else(|e| e.into_inner()).samples.extend_from_slice(&samples[..n as usize * ch]);
        self.dev.written += n;
        self.dev.update();
        Ok(n as usize)
    }

    fn play(&mut self) {
        self.dev.update();
        self.dev.playing = true;
        self.dev.update();
        self.event(CaptureEvent::Play);
    }

    fn pause(&mut self) {
        self.dev.update();
        self.dev.playing = false;
        self.event(CaptureEvent::Pause);
    }

    fn flush(&mut self) {
        self.dev.written = 0;
        self.dev.played = 0;
        self.dev.carry = 0.0;
        self.event(CaptureEvent::Flush);
    }

    fn drain(&mut self) {
        self.event(CaptureEvent::Drain);
    }

    fn played_frames(&self) -> u64 {
        let mut copy = self.dev;
        copy.update();
        copy.played
    }
}
