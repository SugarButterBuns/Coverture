//! The audio engine: a decoder + output thread that plays a chain of tracks gaplessly into an
//! [`AudioSink`].
//!
//! The engine knows nothing about queues. The state holder tells it what to play now
//! (`Load`), what follows the item being decoded (`SetNext`, answering the engine's `NeedNext`),
//! and play/pause/seek. The engine reports when the *audible* item changes (`Transitioned`,
//! detected from the sink's playback head, so it is exact even with output latency), when the
//! end of the chain was played out (`Ended`), "pause on repeat" stops (`PausedAtEnd`), and
//! per-track failures (`Error`, reported once the failed item becomes current).
//!
//! Gapless: as soon as the next item is known it is opened on a helper thread; when the item
//! being written ends, its samples are written right after the previous ones, so no silence is
//! inserted. If the next item has a different sample rate or channel count, the engine waits
//! until the sink has played everything, then reconfigures it.
//!
//! Robustness: a decoder panic fails the item (like a decode error) instead of killing the
//! thread; a failing sink is rebuilt from the audible position with an exponential backoff.

pub mod sink;
pub mod source;
mod mp4;
#[cfg(all(feature = "desktop", windows))]
pub mod desktop;

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

pub use mp4::{parse_itunsmpb, GaplessInfo};
pub use sink::{AudioSink, Capture, CaptureEvent, CaptureSink, NullSink, SinkError, SinkFormat};
pub use source::{open_stream, DecodedStream, FallbackDecoder, StreamError, StreamFormat, SymphoniaStream};

use crate::queue::EntryId;
use crate::replaygain::apply_volume_f32;
use crate::track::TrackMedia;

/// Frames written to the sink per call (bounded so commands are serviced promptly).
const WRITE_CHUNK_FRAMES: usize = 2048;
/// Poll interval while waiting for the sink to play out data.
const POLL: Duration = Duration::from_millis(4);
const MIN_NAP: Duration = Duration::from_millis(2);
/// Longest sleep while the sink plays out its last data (it may still have padding to write).
const DRAIN_NAP: Duration = Duration::from_millis(100);
/// For this long after the output (re)starts, wake at least every [`SETTLE_NAP`]: a device takes
/// a moment to start, and the reported position runs on from the last look at its clock.
const SETTLE: Duration = Duration::from_millis(1000);
const SETTLE_NAP: Duration = Duration::from_millis(40);
/// The most channels sent to a sink (Android's `AudioTrack` takes at most 8); streams with more
/// are downmixed to stereo.
pub const MAX_SINK_CHANNELS: u16 = 8;
/// Backoff after a failing sink (write or configure error) before trying it again, doubling up
/// to [`SINK_RETRY_MAX`].
const SINK_RETRY_MIN: Duration = Duration::from_millis(100);
const SINK_RETRY_MAX: Duration = Duration::from_secs(2);
/// Consecutive sink configuration failures tolerated (with backoff) before the item being
/// written is failed (and so skipped by the state holder).
const CONFIGURE_ATTEMPTS: u32 = 4;

#[derive(Clone)]
pub(crate) struct Item {
    pub entry: EntryId,
    pub media: Arc<dyn TrackMedia>,
    /// Linear ReplayGain volume.
    pub gain: f32,
}

#[derive(Clone)]
pub(crate) struct NextItem {
    pub item: Item,
    /// Stop (pause) at the end of the previous item before starting this one
    /// (ExoPlayer's `pauseAtEndOfMediaItems`, used for "pause on repeat").
    pub pause_before: bool,
}

pub(crate) enum Cmd {
    Load { seq: u64, generation: u64, item: Item, start_ms: u64, play: bool },
    /// What follows `after`. `slot`: the engine slot `after` refers to, when answering a
    /// [`EngineEvent::NeedNext`]; `None` means the audible (earliest) slot of that entry, which is
    /// what the state holder's "current item" is. The distinction matters when the same entry
    /// is in the chain twice (repeat one).
    SetNext { generation: u64, after: EntryId, slot: Option<u64>, next: Option<NextItem> },
    Play { seq: u64 },
    Pause { seq: u64 },
    Seek { seq: u64, generation: u64, position_ms: u64 },
    Stop { seq: u64, generation: u64 },
    SetGain { entry: EntryId, gain: f32 },
    /// The volume in [`Shared`] changed (the engine may be asleep).
    Volume,
    Shutdown,
}

#[derive(Clone, Debug)]
pub(crate) enum EngineEvent {
    /// The audible item changed from `from` to `to` (automatic transition, including a repeat of
    /// the same entry).
    Transitioned { generation: u64, from: EntryId, to: EntryId },
    /// The engine started writing `after` (in engine slot `slot`); tell it what follows.
    NeedNext { generation: u64, after: EntryId, slot: u64 },
    /// Everything was played and there is no next item.
    Ended { generation: u64 },
    /// Playback paused at the end of an item because the next one has `pause_before`.
    PausedAtEnd { generation: u64 },
    /// The current item failed to open or decode.
    Error { generation: u64, entry: EntryId, message: String },
    /// Play state or position changed discontinuously.
    StateChanged { generation: u64 },
}

/// A snapshot of the engine's state, refreshed continuously by the engine thread.
#[derive(Clone, Copy, Debug)]
pub struct EngineStatus {
    pub(crate) generation: u64,
    pub(crate) seq: u64,
    pub(crate) entry: Option<EntryId>,
    /// Position of the audible item, in frames.
    pub position_frames: u64,
    /// Sample rate of the audible item.
    pub sample_rate: u32,
    /// Whether playback is requested.
    pub play_when_ready: bool,
    /// Whether audio is actually advancing.
    pub advancing: bool,
    /// When this snapshot was taken.
    pub updated_at: Instant,
    /// The sink's audio session id.
    pub audio_session_id: Option<i32>,
}

impl EngineStatus {
    /// The position in milliseconds, extrapolated to now if advancing.
    pub fn position_ms(&self) -> u64 {
        if self.sample_rate == 0 {
            return 0;
        }
        let base = self.position_frames * 1000 / self.sample_rate as u64;
        if self.advancing {
            base + self.updated_at.elapsed().as_millis() as u64
        } else {
            base
        }
    }
}

struct Shared {
    status: Mutex<EngineStatus>,
    volume: AtomicU32,
    /// Audio-focus duck multiplier, kept apart from [`Shared::volume`] so ducking and the
    /// user/app volume don't overwrite each other. The output gets `volume * duck`.
    duck: AtomicU32,
}

/// Handle to the engine thread. Dropping it stops the thread.
pub struct Engine {
    tx: Sender<Cmd>,
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

impl Engine {
    pub(crate) fn spawn(
        sink: Box<dyn AudioSink>,
        fallback: Option<Arc<dyn FallbackDecoder>>,
        events: Sender<EngineEvent>,
    ) -> Self {
        let (tx, rx) = mpsc::channel();
        let audio_session_id = sink.audio_session_id();
        let shared = Arc::new(Shared {
            status: Mutex::new(EngineStatus {
                generation: 0,
                seq: 0,
                entry: None,
                position_frames: 0,
                sample_rate: 0,
                play_when_ready: false,
                advancing: false,
                updated_at: Instant::now(),
                audio_session_id,
            }),
            volume: AtomicU32::new(1f32.to_bits()),
            duck: AtomicU32::new(1f32.to_bits()),
        });
        let worker = Worker {
            sink,
            fallback,
            events,
            shared: shared.clone(),
            rx,
            sink_format: None,
            sink_written: 0,
            hw_volume: false,
            applied_volume: f32::NAN,
            generation: 0,
            seq: 0,
            play_when_ready: false,
            chain: VecDeque::new(),
            upcoming: Upcoming::Unknown,
            writer_eos: false,
            pending: Vec::new(),
            pending_pos: 0,
            pending_format: None,
            scratch: Vec::new(),
            ended: false,
            at_end_paused: false,
            resume_through_pause: false,
            drain_hinted: false,
            error_reported: false,
            last_advancing: false,
            sink_blocked: false,
            started_at: Instant::now(),
            sink_retry_at: None,
            sink_failures: 0,
            configure_failures: 0,
            next_slot_id: 0,
            preopen: None,
            shutdown: false,
        };
        let thread = std::thread::Builder::new()
            .name("coverture-playback".into())
            .spawn(move || worker.run())
            .expect("failed to spawn the playback engine thread");
        Self { tx, shared, thread: Some(thread) }
    }

    pub(crate) fn send(&self, cmd: Cmd) {
        let _ = self.tx.send(cmd);
    }

    /// The latest engine status.
    pub fn status(&self) -> EngineStatus {
        *self.shared.status.lock().unwrap()
    }

    /// Set the output volume in `[0, 1]` (for ducking / audio focus). Applied on top of
    /// ReplayGain, in hardware if the sink supports it.
    pub fn set_volume(&self, volume: f32) {
        self.shared.volume.store(volume.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
        self.send(Cmd::Volume);
    }

    /// The current output volume (without the duck multiplier).
    pub fn volume(&self) -> f32 {
        f32::from_bits(self.shared.volume.load(Ordering::Relaxed))
    }

    /// Set the audio-focus duck multiplier in `[0, 1]` (1 = not ducked). Multiplied with
    /// [`set_volume`](Self::set_volume)'s value, so the two never clash.
    pub fn set_duck_volume(&self, duck: f32) {
        self.shared.duck.store(duck.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
        self.send(Cmd::Volume);
    }

    /// The current duck multiplier.
    pub fn duck_volume(&self) -> f32 {
        f32::from_bits(self.shared.duck.load(Ordering::Relaxed))
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        let _ = self.tx.send(Cmd::Shutdown);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

struct Slot {
    /// Unique per engine (an entry can occupy several slots when it repeats).
    id: u64,
    item: Item,
    pause_before: bool,
    stream: Option<Box<dyn DecodedStream>>,
    error: Option<String>,
    format: Option<StreamFormat>,
    /// Sink frame (in the current sink epoch) where this slot's audio starts.
    sink_start: u64,
    /// Track frame corresponding to `sink_start`.
    start_frame: u64,
    /// Frames of this slot written to the sink in the current epoch.
    written: u64,
}

enum Upcoming {
    Unknown,
    Known(Option<NextItem>),
}

type OpenResult = Result<Box<dyn DecodedStream>, StreamError>;

/// The upcoming item, being opened on a helper thread as soon as it is known, so the gapless
/// switch at the end of the current item doesn't stall on probing a file (slow storage, a
/// `MediaCodec` fallback) while the sink only has a fraction of a second buffered.
struct Preopen {
    entry: EntryId,
    media: Arc<dyn TrackMedia>,
    rx: Receiver<OpenResult>,
}


enum Wait {
    Block,
    Timeout(Duration),
    Poll,
}

struct Worker {
    sink: Box<dyn AudioSink>,
    fallback: Option<Arc<dyn FallbackDecoder>>,
    events: Sender<EngineEvent>,
    shared: Arc<Shared>,
    rx: Receiver<Cmd>,
    sink_format: Option<SinkFormat>,
    sink_written: u64,
    hw_volume: bool,
    applied_volume: f32,
    generation: u64,
    seq: u64,
    play_when_ready: bool,
    /// `chain[0]` is audible; the last slot is the one being written.
    chain: VecDeque<Slot>,
    /// What follows the slot being written.
    upcoming: Upcoming,
    writer_eos: bool,
    pending: Vec<f32>,
    pending_pos: usize,
    pending_format: Option<StreamFormat>,
    scratch: Vec<f32>,
    ended: bool,
    at_end_paused: bool,
    resume_through_pause: bool,
    drain_hinted: bool,
    error_reported: bool,
    last_advancing: bool,
    sink_blocked: bool,
    /// When the output last (re)started.
    started_at: Instant,
    /// The sink failed: don't touch it again before this.
    sink_retry_at: Option<Instant>,
    /// Consecutive sink failures (backoff exponent); reset by a successful write.
    sink_failures: u32,
    /// Consecutive configuration failures; reset by a successful configuration.
    configure_failures: u32,
    next_slot_id: u64,
    preopen: Option<Preopen>,
    shutdown: bool,
}

impl Worker {
    fn run(mut self) {
        loop {
            match self.wait_mode() {
                Wait::Block => match self.rx.recv() {
                    Ok(c) => self.handle(c),
                    Err(_) => break,
                },
                Wait::Timeout(d) => match self.rx.recv_timeout(d) {
                    Ok(c) => self.handle(c),
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => break,
                },
                Wait::Poll => {}
            }
            while let Ok(c) = self.rx.try_recv() {
                self.handle(c);
            }
            if self.shutdown {
                break;
            }
            self.apply_volume();
            self.check_transitions();
            self.check_errors();
            if self.play_when_ready {
                self.pump();
                self.check_transitions();
                self.check_errors();
            }
            self.update_status();
        }
        self.sink.pause();
    }

    fn emit(&self, e: EngineEvent) {
        // Publish the state the event refers to before the listener can query it.
        self.refresh_status();
        let _ = self.events.send(e);
    }

    fn state_changed(&self) {
        self.emit(EngineEvent::StateChanged { generation: self.generation });
    }

    fn played(&self) -> u64 {
        if self.sink_format.is_some() { self.sink.played_frames().min(self.sink_written) } else { 0 }
    }

    fn wait_mode(&self) -> Wait {
        if self.chain.is_empty() {
            return Wait::Block;
        }
        let front_failed = self.chain[0].error.is_some() && !self.error_reported;
        if !self.play_when_ready {
            // While paused nothing advances, except that a failed item whose audio was all
            // played must still be reported (see `check_errors`).
            return if front_failed && self.played() >= self.sink_written {
                Wait::Timeout(POLL)
            } else {
                Wait::Block
            };
        }
        if self.ended || (front_failed && self.error_reported) {
            return Wait::Block;
        }
        if let Some(at) = self.sink_retry_at {
            let now = Instant::now();
            if at > now {
                return Wait::Timeout(at - now);
            }
        }
        if self.sink_blocked {
            return Wait::Timeout(self.nap(self.sink.refill_after()));
        }
        let has_data = self.pending_pos < self.pending.len();
        if has_data && self.sink_format.is_some() && self.pending_sink_format() != self.sink_format {
            // Waiting for the sink to play out before reconfiguring for the new format: nothing
            // to do but wait for the playback head.
            return Wait::Timeout(self.nap(DRAIN_NAP).max(POLL));
        }
        let can_decode = !self.writer_eos && self.chain.back().is_some_and(|s| s.stream.is_some());
        if has_data || can_decode { Wait::Poll } else { Wait::Timeout(self.nap(DRAIN_NAP).max(POLL)) }
    }

    /// How long the engine may sleep, at most `limit`: until the next item, or the end of what was
    /// written, becomes audible. Commands wake it at any time.
    fn nap(&self, limit: Duration) -> Duration {
        let limit = if self.started_at.elapsed() < SETTLE { limit.min(SETTLE_NAP) } else { limit };
        let Some(format) = self.sink_format else { return limit };
        let next = self.chain.get(1).map_or(self.sink_written, |s| s.sink_start);
        let left = next.saturating_sub(self.played());
        limit.min(Duration::from_secs_f64(left as f64 / format.sample_rate.max(1) as f64)).max(MIN_NAP)
    }

    fn start_sink(&mut self) {
        self.started_at = Instant::now();
        self.sink.play();
    }

    /// The sink format the pending samples need.
    fn pending_sink_format(&self) -> Option<SinkFormat> {
        self.pending_format.map(|f| SinkFormat { sample_rate: f.sample_rate, channels: f.channels })
    }

    fn handle(&mut self, cmd: Cmd) {
        match cmd {
            Cmd::Load { seq, generation, item, start_ms, play } => {
                self.seq = seq;
                self.generation = generation;
                self.reset_output();
                self.chain.clear();
                self.upcoming = Upcoming::Unknown;
                self.play_when_ready = play;
                // (Skipping to the next item can reuse its pre-opened stream.)
                let mut slot = self.open_slot(item, false);
                self.preopen = None;
                if let Some(stream) = slot.stream.as_mut() {
                    let frame = ms_to_frames(start_ms, stream.format().sample_rate);
                    if frame > 0 {
                        if let Err(e) = source::catch_panic("seeking", || stream.seek(frame)) {
                            slot.error = Some(e.to_string());
                            slot.stream = None;
                        } else {
                            slot.start_frame = frame;
                        }
                    }
                }
                self.chain.push_back(slot);
                if self.play_when_ready && self.sink_format.is_some() {
                    self.start_sink();
                }
                self.state_changed();
            }
            Cmd::SetNext { generation, after, slot, next } => {
                if generation == self.generation {
                    self.set_next(after, slot, next);
                }
            }
            Cmd::Play { seq } => {
                self.seq = seq;
                self.play_when_ready = true;
                if self.at_end_paused {
                    self.at_end_paused = false;
                    self.resume_through_pause = true;
                }
                if self.sink_format.is_some() && !self.chain.is_empty() {
                    self.start_sink();
                }
                self.state_changed();
            }
            Cmd::Pause { seq } => {
                self.seq = seq;
                self.play_when_ready = false;
                self.sink.pause();
                self.state_changed();
            }
            Cmd::Seek { seq, generation, position_ms } => {
                self.seq = seq;
                if generation == self.generation && !self.chain.is_empty() {
                    let rate = self.chain[0].format.map(|f| f.sample_rate).unwrap_or(0);
                    self.seek_front(ms_to_frames(position_ms, rate));
                }
                self.state_changed();
            }
            Cmd::Stop { seq, generation } => {
                self.seq = seq;
                self.generation = generation;
                self.reset_output();
                self.chain.clear();
                self.upcoming = Upcoming::Unknown;
                self.preopen = None;
                self.state_changed();
            }
            Cmd::SetGain { entry, gain } => {
                for s in self.chain.iter_mut().filter(|s| s.item.entry == entry) {
                    s.item.gain = gain;
                }
                if let Upcoming::Known(Some(n)) = &mut self.upcoming
                    && n.item.entry == entry {
                        n.item.gain = gain;
                    }
            }
            // Applied by the loop, before anything else is written.
            Cmd::Volume => {}
            Cmd::Shutdown => self.shutdown = true,
        }
    }

    /// Pause and flush the sink and clear all per-chain flags and buffers.
    fn reset_output(&mut self) {
        if self.sink_format.is_some() {
            self.sink.pause();
            self.sink.flush();
        }
        self.sink_written = 0;
        self.pending.clear();
        self.pending_pos = 0;
        self.pending_format = None;
        self.writer_eos = false;
        self.ended = false;
        self.at_end_paused = false;
        self.resume_through_pause = false;
        self.drain_hinted = false;
        self.error_reported = false;
        self.sink_blocked = false;
    }

    /// Opens `item` (taking its pre-opened stream if there is one) into a new slot.
    fn open_slot(&mut self, item: Item, pause_before: bool) -> Slot {
        let preopened = match self.preopen.take() {
            Some(p) if p.entry == item.entry && Arc::ptr_eq(&p.media, &item.media) => p.rx.recv().ok(),
            other => {
                self.preopen = other;
                None
            }
        };
        let opened = match preopened {
            Some(r) => r,
            None => open_stream(item.media.as_ref(), self.fallback.as_ref()),
        };
        let (stream, error) = match opened {
            Ok(s) => (Some(s), None),
            Err(e) => {
                log::warn!("failed to open {}: {e}", item.media.uri());
                (None, Some(e.to_string()))
            }
        };
        let format = stream.as_ref().map(|s| s.format());
        self.next_slot_id += 1;
        Slot {
            id: self.next_slot_id,
            item,
            pause_before,
            stream,
            error,
            format,
            sink_start: self.sink_written,
            start_frame: 0,
            written: 0,
        }
    }

    /// The audible position (frames) of the front slot.
    fn front_position(&self) -> u64 {
        let played = self.played();
        match self.chain.front() {
            Some(s) => s.start_frame + played.saturating_sub(s.sink_start).min(s.written),
            None => 0,
        }
    }

    /// Flush everything and restart the front slot at `frame`. Items written ahead are dropped;
    /// the item that followed the front slot becomes the known upcoming item again.
    fn seek_front(&mut self, frame: u64) {
        let Some(mut front) = self.chain.pop_front() else { return };
        if let Some(next) = self.chain.pop_front() {
            self.set_upcoming(Upcoming::Known(Some(NextItem { item: next.item, pause_before: next.pause_before })));
        }
        self.chain.clear();
        self.reset_output();
        if let Some(stream) = front.stream.as_mut()
            && let Err(e) = source::catch_panic("seeking", || stream.seek(frame)) {
                front.error = Some(e.to_string());
                front.stream = None;
            }
        front.sink_start = 0;
        front.start_frame = frame;
        front.written = 0;
        self.chain.push_back(front);
        if self.play_when_ready && self.sink_format.is_some() {
            self.start_sink();
        }
    }

    /// Sets what follows the slot being written, starting to pre-open it.
    fn set_upcoming(&mut self, upcoming: Upcoming) {
        if let Upcoming::Known(Some(next)) = &upcoming {
            let item = next.item.clone();
            self.start_preopen(&item);
        }
        self.upcoming = upcoming;
    }

    fn start_preopen(&mut self, item: &Item) {
        if self.preopen.as_ref().is_some_and(|p| p.entry == item.entry && Arc::ptr_eq(&p.media, &item.media)) {
            return;
        }
        let (tx, rx) = mpsc::channel();
        let media = item.media.clone();
        let fallback = self.fallback.clone();
        let spawned = std::thread::Builder::new().name("coverture-preopen".into()).spawn(move || {
            // If the engine moved on meanwhile, the receiver is gone and the stream is dropped.
            let _ = tx.send(open_stream(media.as_ref(), fallback.as_ref()));
        });
        self.preopen = match spawned {
            Ok(_) => Some(Preopen { entry: item.entry, media: item.media.clone(), rx }),
            Err(e) => {
                log::warn!("cannot pre-open the next item: {e}");
                None
            }
        };
    }

    fn set_next(&mut self, after: EntryId, slot: Option<u64>, next: Option<NextItem>) {
        let p = match slot {
            Some(id) => self.chain.iter().position(|s| s.id == id && s.item.entry == after),
            // The state holder's current item: the audible, i.e. earliest, slot of the entry.
            // (With repeat one the entry is also the slot written after it; matching that one
            // instead would leave the already-written repeat in place.)
            None => self.chain.iter().position(|s| s.item.entry == after),
        };
        let Some(p) = p else { return };
        if p + 1 == self.chain.len() {
            self.set_upcoming(Upcoming::Known(next));
            return;
        }
        let following = &self.chain[p + 1];
        let same = next.as_ref().is_some_and(|n| {
            n.item.entry == following.item.entry && n.pause_before == following.pause_before
        });
        if same {
            return;
        }
        // Something different follows now, but audio of the old successor was already written:
        // rewrite from the current position.
        let pos = self.front_position();
        let (front_entry, front_slot) = (self.chain[0].item.entry, self.chain[0].id);
        self.seek_front(pos);
        if p == 0 {
            self.set_upcoming(Upcoming::Known(next));
        } else {
            self.upcoming = Upcoming::Unknown;
            self.emit(EngineEvent::NeedNext { generation: self.generation, after: front_entry, slot: front_slot });
        }
    }

    /// Pop slots whose successor's audio has started playing, reporting transitions.
    fn check_transitions(&mut self) {
        if self.chain.len() < 2 {
            return;
        }
        let played = self.played();
        while self.chain.len() >= 2 && played >= self.chain[1].sink_start {
            let old = self.chain.pop_front().unwrap();
            let new = &self.chain[0];
            self.emit(EngineEvent::Transitioned {
                generation: self.generation,
                from: old.item.entry,
                to: new.item.entry,
            });
            self.state_changed();
        }
    }

    fn check_errors(&mut self) {
        if self.error_reported {
            return;
        }
        let Some(front) = self.chain.front() else { return };
        if let Some(message) = &front.error
            && self.chain.len() == 1 && self.played() >= self.sink_written {
                self.error_reported = true;
                self.emit(EngineEvent::Error {
                    generation: self.generation,
                    entry: front.item.entry,
                    message: message.clone(),
                });
                self.state_changed();
            }
    }

    fn apply_volume(&mut self) {
        let v = f32::from_bits(self.shared.volume.load(Ordering::Relaxed))
            * f32::from_bits(self.shared.duck.load(Ordering::Relaxed));
        if v != self.applied_volume {
            self.applied_volume = v;
            if self.sink_format.is_some() {
                self.hw_volume = self.sink.set_volume(v);
            }
        }
    }

    /// Decode and write a bounded amount of audio.
    fn pump(&mut self) {
        self.sink_blocked = false;
        if let Some(at) = self.sink_retry_at {
            if Instant::now() < at {
                return;
            }
            self.sink_retry_at = None;
        }
        for _ in 0..16 {
            if self.chain.is_empty() || !self.play_when_ready {
                return;
            }
            if self.pending_pos < self.pending.len() {
                let fmt = self.pending_format.expect("pending data without format");
                let want = SinkFormat { sample_rate: fmt.sample_rate, channels: fmt.channels };
                if self.sink_format != Some(want) {
                    if !self.reconfigure(want) {
                        return;
                    }
                    continue;
                }
                if self.drain_hinted {
                    // More data after a drain hint: make sure the sink runs again.
                    self.drain_hinted = false;
                    self.start_sink();
                }
                let ch = fmt.channels as usize;
                let end = (self.pending_pos + WRITE_CHUNK_FRAMES * ch).min(self.pending.len());
                let chunk = &self.pending[self.pending_pos..end];
                let result = if self.hw_volume || self.applied_volume == 1.0 {
                    self.sink.write(chunk)
                } else {
                    self.scratch.clear();
                    self.scratch.extend(chunk.iter().map(|s| s * self.applied_volume));
                    self.sink.write(&self.scratch)
                };
                match result {
                    Ok(0) => {
                        self.sink_blocked = true;
                        return;
                    }
                    Ok(n) => {
                        self.sink_failures = 0;
                        self.pending_pos += n * ch;
                        self.sink_written += n as u64;
                        if let Some(w) = self.chain.back_mut() {
                            w.written += n as u64;
                        }
                    }
                    Err(e) => {
                        self.on_sink_failure("audio sink write", &e);
                        // The output is broken (e.g. its AudioTrack died and could not be
                        // recreated): rebuild it from the audible position after the backoff.
                        // Forgetting the format makes the next write configure it afresh.
                        let pos = self.front_position();
                        self.sink_format = None;
                        self.seek_front(pos);
                        return;
                    }
                }
                continue;
            }
            let writer = self.chain.back_mut().unwrap();
            if !self.writer_eos {
                if let Some(stream) = writer.stream.as_mut() {
                    self.pending.clear();
                    self.pending_pos = 0;
                    let pending = &mut self.pending;
                    match source::catch_panic("decoding", || stream.read(pending)) {
                        Ok(true) => {
                            let mut fmt = stream.format();
                            writer.format = Some(fmt);
                            if fmt.channels > MAX_SINK_CHANNELS {
                                downmix_to_stereo(&mut self.pending, fmt.channels as usize);
                                fmt.channels = 2;
                            }
                            self.pending_format = Some(fmt);
                            apply_volume_f32(&mut self.pending, writer.item.gain);
                        }
                        Ok(false) => self.writer_eos = true,
                        Err(e) => {
                            log::warn!("decoding {} failed: {e}", writer.item.media.uri());
                            writer.error = Some(e.to_string());
                            writer.stream = None;
                            self.pending.clear();
                            self.writer_eos = true;
                        }
                    }
                    continue;
                }
                self.writer_eos = true;
            }
            self.on_writer_end();
            return;
        }
    }

    /// Reconfigure the sink for a new format once everything written was played. Returns whether
    /// the sink is ready.
    fn reconfigure(&mut self, want: SinkFormat) -> bool {
        if self.sink_format.is_some() && self.played() < self.sink_written {
            if !self.drain_hinted {
                self.drain_hinted = true;
                self.sink.drain();
            }
            return false;
        }
        // Everything was played: finish pending transitions, then rebase the remaining slot.
        self.check_transitions();
        let played = self.played();
        if let Some(front) = self.chain.front_mut() {
            front.start_frame += played.saturating_sub(front.sink_start).min(front.written);
            front.sink_start = 0;
            front.written = 0;
        }
        self.drain_hinted = false;
        self.sink_written = 0;
        match self.sink.configure(want) {
            Ok(()) => {
                self.configure_failures = 0;
                self.sink_format = Some(want);
                self.applied_volume = f32::NAN;
                self.apply_volume();
                if self.play_when_ready {
                    self.start_sink();
                }
                let id = self.sink.audio_session_id();
                self.shared.status.lock().unwrap().audio_session_id = id;
                true
            }
            Err(e) => {
                self.sink_format = None;
                self.configure_failures += 1;
                if self.configure_failures < CONFIGURE_ATTEMPTS {
                    // Possibly transient (e.g. the audio server restarting): keep the pending
                    // audio and try again after a backoff.
                    self.on_sink_failure("audio sink configuration", &e);
                    return false;
                }
                // The format itself is refused: fail the item (the state holder skips it).
                log::error!("audio sink configuration failed {} times, giving up on the item: {e}", self.configure_failures);
                self.configure_failures = 0;
                if let Some(w) = self.chain.back_mut() {
                    w.error = Some(e.to_string());
                    w.stream = None;
                }
                self.pending.clear();
                self.pending_pos = 0;
                self.writer_eos = true;
                false
            }
        }
    }

    /// Backs off after a sink error, logging only the first few of a series (and then every
    /// power of two) so a broken output doesn't flood the log.
    fn on_sink_failure(&mut self, what: &str, e: &SinkError) {
        self.sink_failures = self.sink_failures.saturating_add(1);
        let n = self.sink_failures;
        let backoff = SINK_RETRY_MIN.saturating_mul(1 << (n - 1).min(10)).min(SINK_RETRY_MAX);
        if n <= 3 || n.is_power_of_two() {
            log::error!("{what} failed ({n} in a row); retrying in {backoff:?}: {e}");
        }
        self.sink_retry_at = Some(Instant::now() + backoff);
    }

    /// The slot being written has no more audio.
    fn on_writer_end(&mut self) {
        let writer = self.chain.back().unwrap();
        if writer.error.is_some() {
            // Reported by `check_errors` once it is the audible item and played out.
            return;
        }
        let drained = self.played() >= self.sink_written;
        match &self.upcoming {
            Upcoming::Unknown => {}
            Upcoming::Known(None) => {
                if drained {
                    if !self.ended {
                        self.ended = true;
                        self.emit(EngineEvent::Ended { generation: self.generation });
                        self.state_changed();
                    }
                } else if !self.drain_hinted && self.sink_format.is_some() {
                    self.drain_hinted = true;
                    self.sink.drain();
                }
            }
            Upcoming::Known(Some(next)) => {
                if next.pause_before && !self.resume_through_pause {
                    if drained {
                        if !self.at_end_paused {
                            self.at_end_paused = true;
                            self.play_when_ready = false;
                            self.sink.pause();
                            self.emit(EngineEvent::PausedAtEnd { generation: self.generation });
                            self.state_changed();
                        }
                    } else if !self.drain_hinted && self.sink_format.is_some() {
                        self.drain_hinted = true;
                        self.sink.drain();
                    }
                    return;
                }
                let next = next.clone();
                self.resume_through_pause = false;
                let entry = next.item.entry;
                let slot = self.open_slot(next.item, next.pause_before);
                let slot_id = slot.id;
                self.chain.push_back(slot);
                self.upcoming = Upcoming::Unknown;
                self.writer_eos = false;
                self.emit(EngineEvent::NeedNext { generation: self.generation, after: entry, slot: slot_id });
            }
        }
    }

    fn advancing(&self) -> bool {
        self.play_when_ready
            && !self.ended
            && !self.at_end_paused
            && self.chain.front().is_some_and(|f| f.error.is_none())
    }

    fn refresh_status(&self) {
        let front = self.chain.front();
        let advancing = self.advancing();
        let status = EngineStatus {
            generation: self.generation,
            seq: self.seq,
            entry: front.map(|f| f.item.entry),
            position_frames: self.front_position(),
            sample_rate: front.and_then(|f| f.format).map(|f| f.sample_rate).unwrap_or(0),
            play_when_ready: self.play_when_ready,
            advancing,
            updated_at: Instant::now(),
            audio_session_id: self.sink.audio_session_id(),
        };
        *self.shared.status.lock().unwrap() = status;
    }

    fn update_status(&mut self) {
        self.refresh_status();
        let advancing = self.advancing();
        if advancing != self.last_advancing {
            self.last_advancing = advancing;
            self.state_changed();
        }
    }
}

fn ms_to_frames(ms: u64, rate: u32) -> u64 {
    ms * rate as u64 / 1000
}

/// Downmixes interleaved `channels`-channel audio to stereo in place, for layouts no sink
/// takes (more than [`MAX_SINK_CHANNELS`]). The layout of such streams is rarely known, so
/// even channels (WAVE order: FL, FC, BL, ...) go left and odd ones right, LFE (index 3)
/// excluded, each side averaged.
pub(crate) fn downmix_to_stereo(samples: &mut Vec<f32>, channels: usize) {
    if channels <= 2 {
        return;
    }
    let frames = samples.len() / channels;
    for f in 0..frames {
        let frame = &samples[f * channels..(f + 1) * channels];
        let (mut l, mut nl, mut r, mut nr) = (0.0f32, 0u32, 0.0f32, 0u32);
        for (c, s) in frame.iter().enumerate() {
            if c == 3 {
                continue;
            }
            if c % 2 == 0 {
                l += s;
                nl += 1;
            } else {
                r += s;
                nr += 1;
            }
        }
        // Writing frame f's output (2 samples at 2f) never overtakes frame f+1's input.
        samples[2 * f] = l / nl.max(1) as f32;
        samples[2 * f + 1] = r / nr.max(1) as f32;
    }
    samples.truncate(frames * 2);
}

#[cfg(test)]
mod tests {
    use super::downmix_to_stereo;

    #[test]
    fn downmix_averages_even_left_odd_right_without_lfe() {
        // Two 10-channel frames: channel c carries c (+ 100 in the second frame).
        let mut s: Vec<f32> = (0..20).map(|i| (i % 10) as f32 + if i >= 10 { 100.0 } else { 0.0 }).collect();
        downmix_to_stereo(&mut s, 10);
        // Left: 0, 2, 4, 6, 8 → 4; right: 1, 5, 7, 9 (3 is LFE) → 5.5.
        assert_eq!(s, vec![4.0, 5.5, 104.0, 105.5]);
    }

    #[test]
    fn downmix_leaves_stereo_alone() {
        let mut s = vec![0.1, 0.2, 0.3, 0.4];
        downmix_to_stereo(&mut s, 2);
        assert_eq!(s, vec![0.1, 0.2, 0.3, 0.4]);
    }
}
