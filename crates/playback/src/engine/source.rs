//! Decoding: the [`DecodedStream`] abstraction, the symphonia implementation, and the
//! [`FallbackDecoder`] hook for codecs symphonia lacks (Opus, ...), which the Android layer
//! implements with NDK `AMediaExtractor`/`AMediaCodec`.

use std::io::{self, Read, Seek, SeekFrom};
use std::sync::Arc;

use symphonia::core::codecs::audio::{AudioDecoder, AudioDecoderOptions};
use symphonia::core::errors::{Error as SymError, SeekErrorKind};
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, FormatReader, SeekMode, SeekTo, TrackType};
use symphonia::core::io::{MediaSourceStream, MediaSourceStreamOptions};
use symphonia::core::meta::MetadataOptions;
use symphonia::core::units::{Duration as SymDuration, TimeBase, Timestamp};

use super::mp4;
use crate::track::{MediaSource, TrackMedia};

/// The format of decoded audio: interleaved `f32` samples.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct StreamFormat {
    /// Frames per second.
    pub sample_rate: u32,
    /// Interleaved channels per frame.
    pub channels: u16,
}

/// A decoding error.
#[derive(Debug)]
pub enum StreamError {
    /// The container or codec is not supported by this decoder (the engine then tries the
    /// fallback decoder, if any).
    Unsupported(String),
    /// Reading the media failed.
    Io(io::Error),
    /// The media is malformed or decoding failed irrecoverably.
    Decode(String),
}

impl std::fmt::Display for StreamError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StreamError::Unsupported(m) => write!(f, "unsupported: {m}"),
            StreamError::Io(e) => write!(f, "i/o error: {e}"),
            StreamError::Decode(m) => write!(f, "decode error: {m}"),
        }
    }
}

impl std::error::Error for StreamError {}

impl From<io::Error> for StreamError {
    fn from(e: io::Error) -> Self {
        StreamError::Io(e)
    }
}

/// A source of decoded PCM for one track.
///
/// # Contract (also for [`FallbackDecoder`] implementations)
///
/// * Output is interleaved `f32` in `[-1, 1]`, in symphonia/WAVE channel order.
/// * **Gapless**: the stream must only produce the *valid* frames of the track: encoder delay
///   (priming) and padding must already be trimmed (`MediaFormat.KEY_ENCODER_DELAY` /
///   `KEY_ENCODER_PADDING` with `AMediaCodec`), so consecutive tracks join seamlessly.
/// * **Frame-accurate seeking**: after `seek(frame)`, the next frame produced must be exactly
///   frame `frame` of the valid timeline (decode from a preceding sync point and discard).
///   Seeking past the end makes the stream end.
/// * [`format`](Self::format) may change between reads (all samples appended by one `read` call
///   are in the format returned by `format()` after that call); the engine then reconfigures the
///   sink.
pub trait DecodedStream: Send {
    /// The current output format.
    fn format(&self) -> StreamFormat;
    /// The number of valid frames in the track, if known.
    fn duration_frames(&self) -> Option<u64>;
    /// Decode some audio and append it to `out` (interleaved). Returns `Ok(false)` at the end of
    /// the stream, `Ok(true)` otherwise (possibly having appended nothing). Recoverable corruption
    /// should be skipped internally; an `Err` is fatal for the track.
    fn read(&mut self, out: &mut Vec<f32>) -> Result<bool, StreamError>;
    /// Seek to a frame of the valid timeline. See the trait docs.
    fn seek(&mut self, frame: u64) -> Result<(), StreamError>;
}

/// A decoder used when symphonia cannot open a track (e.g. Opus, or a codec variant symphonia
/// does not handle). The Android layer implements this with `AMediaExtractor` + `AMediaCodec`
/// (opening the track through its URI / file descriptor); see [`DecodedStream`] for the stream
/// contract.
pub trait FallbackDecoder: Send + Sync {
    /// Open the track for decoding. Return [`StreamError::Unsupported`] if it cannot handle it.
    fn open(&self, media: &dyn TrackMedia) -> Result<Box<dyn DecodedStream>, StreamError>;
}

/// Open a track: symphonia first, then the fallback decoder (if any) when symphonia does not
/// support the container or codec, or fails to probe it.
pub fn open_stream(
    media: &dyn TrackMedia,
    fallback: Option<&Arc<dyn FallbackDecoder>>,
) -> Result<Box<dyn DecodedStream>, StreamError> {
    // A symphonia panic on malformed media counts as "could not decode": try the fallback.
    match catch_panic("opening with symphonia", || SymphoniaStream::open(media)) {
        Ok(s) => Ok(Box::new(s)),
        Err(StreamError::Io(e)) => Err(StreamError::Io(e)),
        Err(e) => match fallback {
            Some(fb) => catch_panic("opening with the fallback decoder", || fb.open(media)).map_err(|fe| match fe {
                StreamError::Unsupported(m) => StreamError::Unsupported(format!("{e}; fallback: {m}")),
                other => other,
            }),
            None => Err(e),
        },
    }
}

/// Runs a decoder call, turning a panic (a decoder bug hit by malformed media) into a
/// [`StreamError::Decode`]: the track fails and is skipped, like an ExoPlayer decoder error,
/// instead of the panic killing the engine thread (and freezing playback "playing").
pub(crate) fn catch_panic<T>(what: &str, f: impl FnOnce() -> Result<T, StreamError>) -> Result<T, StreamError> {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)) {
        Ok(r) => r,
        Err(payload) => {
            let msg = payload
                .downcast_ref::<&str>()
                .map(|s| s.to_string())
                .or_else(|| payload.downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "unknown panic".into());
            log::error!("{what} panicked: {msg}");
            Err(StreamError::Decode(format!("{what} panicked: {msg}")))
        }
    }
}

/// Adapts our [`MediaSource`] to symphonia's.
struct SourceAdapter(Box<dyn MediaSource>);

impl Read for SourceAdapter {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.0.read(buf)
    }
}

impl Seek for SourceAdapter {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        self.0.seek(pos)
    }
}

impl symphonia::core::io::MediaSource for SourceAdapter {
    fn is_seekable(&self) -> bool {
        self.0.is_seekable()
    }

    fn byte_len(&self) -> Option<u64> {
        self.0.byte_len()
    }
}

fn sym_err(e: SymError) -> StreamError {
    match e {
        SymError::IoError(e) => StreamError::Io(e),
        SymError::Unsupported(m) => StreamError::Unsupported(m.to_string()),
        other => StreamError::Decode(other.to_string()),
    }
}

/// A [`DecodedStream`] backed by symphonia.
///
/// Gapless trimming is done here (decoders run with `gapless(false)`) from the per-packet
/// trim information symphonia's demuxers provide (LAME/Xing for MP3, Ogg granule positions, ...),
/// plus MP4 edit lists / `iTunSMPB`, which symphonia does not apply.
pub struct SymphoniaStream {
    reader: Box<dyn FormatReader>,
    decoder: Box<dyn AudioDecoder>,
    track_id: u32,
    time_base: Option<TimeBase>,
    format: StreamFormat,
    duration_frames: Option<u64>,
    /// Leading decoded frames that are not part of the valid timeline (MP4 gapless).
    manual_delay: u64,
    /// Number of valid frames (MP4 gapless).
    valid_frames: Option<u64>,
    /// Valid-timeline frame before which decoded frames are discarded (seeking).
    seek_target: u64,
    ended: bool,
    scratch: Vec<f32>,
    /// Audio decoded while priming at open time.
    primed: Vec<f32>,
}

impl SymphoniaStream {
    /// Open and probe a track.
    pub fn open(media: &dyn TrackMedia) -> Result<Self, StreamError> {
        let mut source = media.open()?;
        let gapless = mp4::read_gapless(&mut source);
        source.seek(SeekFrom::Start(0))?;

        let mss = MediaSourceStream::new(
            Box::new(SourceAdapter(source)),
            MediaSourceStreamOptions::default(),
        );
        let mut hint = Hint::new();
        if let Some(ext) = media.extension() {
            hint.with_extension(ext);
        }
        if let Some(mime) = media.mime_type() {
            hint.mime_type(mime);
        }
        let reader = symphonia::default::get_probe()
            .probe(&hint, mss, FormatOptions::default(), MetadataOptions::default())
            .map_err(|e| match e {
                SymError::IoError(io) if io.kind() != io::ErrorKind::UnexpectedEof => StreamError::Io(io),
                SymError::IoError(_) => StreamError::Unsupported("unrecognized format".into()),
                other => StreamError::Unsupported(other.to_string()),
            })?;
        Self::from_reader(reader, gapless)
    }

    fn from_reader(
        reader: Box<dyn FormatReader>,
        gapless: Option<mp4::GaplessInfo>,
    ) -> Result<Self, StreamError> {
        let track = reader
            .default_track(TrackType::Audio)
            .ok_or_else(|| StreamError::Unsupported("no audio track".into()))?;
        let params = track
            .codec_params
            .as_ref()
            .and_then(|p| p.audio())
            .ok_or_else(|| StreamError::Unsupported("no audio codec parameters".into()))?
            .clone();
        let track_id = track.id;
        let time_base = track.time_base;
        let decoder = symphonia::default::get_codecs()
            .make_audio_decoder(&params, &AudioDecoderOptions::default().gapless(false))
            .map_err(|e| StreamError::Unsupported(format!("codec: {e}")))?;

        let sample_rate = params.sample_rate.unwrap_or(0);
        let channels = params.channels.as_ref().map(|c| c.count() as u16).unwrap_or(0);
        let mut duration_frames = track.num_frames.or_else(|| {
            let (tb, dur) = (track.time_base?, track.duration?);
            let t = tb.calc_duration(dur)?;
            (sample_rate > 0).then(|| (t.as_secs_f64() * sample_rate as f64).round() as u64)
        });

        let (manual_delay, valid_frames) = match gapless {
            Some(g) => {
                if g.valid_frames.is_some() {
                    duration_frames = g.valid_frames;
                } else if let Some(d) = duration_frames {
                    duration_frames = Some(d.saturating_sub(g.delay));
                }
                (g.delay, g.valid_frames)
            }
            None => (0, None),
        };

        let mut stream = Self {
            reader,
            decoder,
            track_id,
            time_base,
            format: StreamFormat { sample_rate, channels },
            duration_frames,
            manual_delay,
            valid_frames,
            seek_target: 0,
            ended: false,
            scratch: Vec::new(),
            primed: Vec::new(),
        };
        if sample_rate == 0 || channels == 0 {
            // Parameters incomplete: decode until the first audio to learn the format.
            let mut primed = Vec::new();
            while primed.is_empty() {
                if !stream.read_inner(&mut primed)? {
                    break;
                }
            }
            stream.primed = primed;
            if stream.format.sample_rate == 0 || stream.format.channels == 0 {
                return Err(StreamError::Decode("could not determine the audio format".into()));
            }
        }
        Ok(stream)
    }

    fn ts_to_frames(&self, ts: i64) -> i64 {
        match self.time_base {
            Some(tb) if !(tb.numer.get() == 1 && tb.denom.get() == self.format.sample_rate) => {
                let num = ts as i128 * tb.numer.get() as i128 * self.format.sample_rate as i128;
                (num / tb.denom.get() as i128) as i64
            }
            _ => ts,
        }
    }

    fn frames_to_ts(&self, frames: u64) -> i64 {
        match self.time_base {
            Some(tb) if !(tb.numer.get() == 1 && tb.denom.get() == self.format.sample_rate) => {
                let num = frames as i128 * tb.denom.get() as i128;
                let den = tb.numer.get() as i128 * self.format.sample_rate.max(1) as i128;
                (num / den) as i64
            }
            _ => frames as i64,
        }
    }

    fn dur_to_frames(&self, d: SymDuration) -> u64 {
        self.ts_to_frames(d.get().min(i64::MAX as u64) as i64).max(0) as u64
    }

    fn read_inner(&mut self, out: &mut Vec<f32>) -> Result<bool, StreamError> {
        if self.ended {
            return Ok(false);
        }
        loop {
            let packet = match self.reader.next_packet() {
                Ok(Some(p)) => p,
                Ok(None) => {
                    self.ended = true;
                    return Ok(false);
                }
                Err(SymError::IoError(e)) if e.kind() == io::ErrorKind::UnexpectedEof => {
                    self.ended = true;
                    return Ok(false);
                }
                Err(SymError::ResetRequired) => {
                    // The track list changed; re-create the decoder for our track.
                    let track = self
                        .reader
                        .tracks()
                        .iter()
                        .find(|t| t.id == self.track_id)
                        .or_else(|| self.reader.default_track(TrackType::Audio))
                        .ok_or_else(|| StreamError::Decode("audio track disappeared".into()))?;
                    let params = track
                        .codec_params
                        .as_ref()
                        .and_then(|p| p.audio())
                        .ok_or_else(|| StreamError::Decode("no codec parameters".into()))?
                        .clone();
                    self.track_id = track.id;
                    self.decoder = symphonia::default::get_codecs()
                        .make_audio_decoder(&params, &AudioDecoderOptions::default().gapless(false))
                        .map_err(sym_err)?;
                    continue;
                }
                Err(e) => return Err(sym_err(e)),
            };
            if packet.track_id != self.track_id {
                continue;
            }
            let pts = packet.pts.get();
            let trim_start = packet.trim_start;
            let trim_end = packet.trim_end;
            let buf = match self.decoder.decode(&packet) {
                Ok(b) => b,
                Err(SymError::DecodeError(msg)) => {
                    // Corrupt packet: skip it, like the reference players do.
                    log::warn!("skipping undecodable packet: {msg}");
                    continue;
                }
                Err(SymError::IoError(e)) if e.kind() == io::ErrorKind::UnexpectedEof => {
                    self.ended = true;
                    return Ok(false);
                }
                Err(e) => return Err(sym_err(e)),
            };
            let frames = buf.frames();
            if frames == 0 {
                continue;
            }
            let spec = buf.spec();
            let channels = spec.channels().count() as u16;
            let format = StreamFormat { sample_rate: spec.rate(), channels };
            self.scratch.clear();
            self.scratch.resize(buf.samples_interleaved(), 0.0);
            buf.copy_to_slice_interleaved(&mut self.scratch[..]);
            if format != self.format {
                if !out.is_empty() {
                    // Never mix formats in one read; drop this odd packet's audio.
                    continue;
                }
                self.format = format;
            }

            let ts0 = self.ts_to_frames(pts) - self.manual_delay as i64;
            let ts_trim_start = self.dur_to_frames(trim_start) as usize;
            let ts_trim_end = self.dur_to_frames(trim_end) as usize;
            let mut lo = ts_trim_start.min(frames);
            let mut hi = frames.saturating_sub(ts_trim_end).max(lo);
            let target = self.seek_target as i64;
            if ts0 + (lo as i64) < target {
                lo = (target - ts0).clamp(lo as i64, hi as i64) as usize;
            }
            if let Some(valid) = self.valid_frames {
                let end = valid as i64 - ts0;
                if (hi as i64) > end {
                    hi = end.clamp(lo as i64, hi as i64) as usize;
                }
                if ts0 + lo as i64 >= valid as i64 {
                    self.ended = true;
                    return Ok(false);
                }
            }
            if hi > lo {
                let ch = channels as usize;
                out.extend_from_slice(&self.scratch[lo * ch..hi * ch]);
                return Ok(true);
            }
        }
    }
}

impl DecodedStream for SymphoniaStream {
    fn format(&self) -> StreamFormat {
        self.format
    }

    fn duration_frames(&self) -> Option<u64> {
        self.duration_frames
    }

    fn read(&mut self, out: &mut Vec<f32>) -> Result<bool, StreamError> {
        if !self.primed.is_empty() {
            out.append(&mut self.primed);
            return Ok(true);
        }
        self.read_inner(out)
    }

    fn seek(&mut self, frame: u64) -> Result<(), StreamError> {
        self.primed.clear();
        self.ended = false;
        let ts = self.frames_to_ts(frame + self.manual_delay);
        match self.reader.seek(
            SeekMode::Accurate,
            SeekTo::Timestamp { ts: Timestamp::new(ts), track_id: self.track_id },
        ) {
            Ok(_) => {}
            Err(SymError::SeekError(SeekErrorKind::OutOfRange)) => {
                self.ended = true;
            }
            Err(e) => return Err(sym_err(e)),
        }
        self.decoder.reset();
        self.seek_target = frame;
        Ok(())
    }
}
