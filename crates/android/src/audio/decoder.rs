//! [`MediaCodecDecoder`]: `playback`'s [`FallbackDecoder`] on NDK `AMediaExtractor` +
//! `AMediaCodec` (Opus and anything else the device decodes but symphonia does not).

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::io::{Read, Seek, SeekFrom};
use std::sync::{Mutex, OnceLock};

use jni::objects::JValue;
use ndk_sys as ndk;
use playback::{DecodedStream, FallbackDecoder, MediaSource, StreamError, StreamFormat, TrackMedia};

use crate::callbacks::{content_resolver, parse_uri};
use crate::rt::with_env;

const ENCODING_PCM_16BIT: i32 = 2;
const ENCODING_PCM_FLOAT: i32 = 4;
/// Opus decoders need 80 ms of pre-roll before a seek target to converge (RFC 7845 §4.6).
const OPUS_PREROLL_US: i64 = 80_000;
const CODEC_TIMEOUT_US: i64 = 10_000;
/// Pre-roll for other codecs (MP3 bit reservoir, AAC overlap) after a seek.
const OTHER_PREROLL_US: i64 = 100_000;

/// The fallback decoder. Opens `content://` URIs through `ContentResolver.openFileDescriptor`,
/// filesystem paths (`/…` or `file://…`) directly, and anything else through
/// [`TrackMedia::open`] wrapped in an `AMediaDataSource` (API 28+).
#[derive(Default)]
pub struct MediaCodecDecoder;

impl MediaCodecDecoder {
    pub fn new() -> Self {
        Self
    }
}

impl FallbackDecoder for MediaCodecDecoder {
    fn open(&self, media: &dyn TrackMedia) -> Result<Box<dyn DecodedStream>, StreamError> {
        let stream = CodecStream::open(media)?;
        log::info!(
            "MediaCodec fallback opened {} ({}, {} Hz, {} ch, delay {}, padding {}, {:?} frames)",
            media.uri(),
            stream.mime,
            stream.format.sample_rate,
            stream.format.channels,
            stream.delay,
            stream.padding,
            stream.duration_frames
        );
        Ok(Box::new(stream))
    }
}

fn unsupported(m: impl Into<String>) -> StreamError {
    StreamError::Unsupported(m.into())
}

fn decode_err(m: impl Into<String>) -> StreamError {
    StreamError::Decode(m.into())
}

fn ok(status: ndk::media_status_t, what: &str) -> Result<(), StreamError> {
    if status.0 == 0 { Ok(()) } else { Err(decode_err(format!("{what} failed ({})", status.0))) }
}

fn get_i32(format: *mut ndk::AMediaFormat, key: &CStr) -> Option<i32> {
    let mut v = 0;
    unsafe { ndk::AMediaFormat_getInt32(format, key.as_ptr(), &mut v) }.then_some(v)
}

fn get_i64(format: *mut ndk::AMediaFormat, key: &CStr) -> Option<i64> {
    let mut v = 0;
    unsafe { ndk::AMediaFormat_getInt64(format, key.as_ptr(), &mut v) }.then_some(v)
}

fn get_string(format: *mut ndk::AMediaFormat, key: &CStr) -> Option<String> {
    let mut p: *const c_char = std::ptr::null();
    if unsafe { ndk::AMediaFormat_getString(format, key.as_ptr(), &mut p) } && !p.is_null() {
        Some(unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned())
    } else {
        None
    }
}

// ---------------------------------------------------------------------------------------------
// Data source: fd or AMediaDataSource (API 28, resolved at runtime)
// ---------------------------------------------------------------------------------------------

type ReadAt = unsafe extern "C" fn(*mut c_void, i64, *mut c_void, usize) -> isize;
type GetSize = unsafe extern "C" fn(*mut c_void) -> isize;
type Close = unsafe extern "C" fn(*mut c_void);

struct DataSourceApi {
    new: unsafe extern "C" fn() -> *mut c_void,
    delete: unsafe extern "C" fn(*mut c_void),
    set_userdata: unsafe extern "C" fn(*mut c_void, *mut c_void),
    set_read_at: unsafe extern "C" fn(*mut c_void, ReadAt),
    set_get_size: unsafe extern "C" fn(*mut c_void, GetSize),
    set_close: unsafe extern "C" fn(*mut c_void, Close),
    set_custom: unsafe extern "C" fn(*mut ndk::AMediaExtractor, *mut c_void) -> ndk::media_status_t,
}

fn data_source_api() -> Option<&'static DataSourceApi> {
    static API: OnceLock<Option<DataSourceApi>> = OnceLock::new();
    API.get_or_init(|| unsafe {
        let lib = libc::dlopen(c"libmediandk.so".as_ptr(), libc::RTLD_NOW);
        if lib.is_null() {
            return None;
        }
        let sym = |name: &CStr| {
            let p = libc::dlsym(lib, name.as_ptr());
            (!p.is_null()).then_some(p)
        };
        Some(DataSourceApi {
            new: std::mem::transmute::<*mut c_void, _>(sym(c"AMediaDataSource_new")?),
            delete: std::mem::transmute::<*mut c_void, _>(sym(c"AMediaDataSource_delete")?),
            set_userdata: std::mem::transmute::<*mut c_void, _>(sym(c"AMediaDataSource_setUserdata")?),
            set_read_at: std::mem::transmute::<*mut c_void, _>(sym(c"AMediaDataSource_setReadAt")?),
            set_get_size: std::mem::transmute::<*mut c_void, _>(sym(c"AMediaDataSource_setGetSize")?),
            set_close: std::mem::transmute::<*mut c_void, _>(sym(c"AMediaDataSource_setClose")?),
            set_custom: std::mem::transmute::<*mut c_void, _>(sym(c"AMediaExtractor_setDataSourceCustom")?),
        })
    })
    .as_ref()
}

/// The state behind an `AMediaDataSource` (boxed; pointer passed as userdata).
struct CustomSource {
    source: Mutex<Box<dyn MediaSource>>,
    len: Option<u64>,
}

unsafe extern "C" fn ds_read_at(userdata: *mut c_void, offset: i64, buf: *mut c_void, size: usize) -> isize {
    let s = unsafe { &*(userdata as *const CustomSource) };
    if size == 0 {
        return 0;
    }
    let Ok(mut src) = s.source.lock() else { return -1 };
    if src.seek(SeekFrom::Start(offset.max(0) as u64)).is_err() {
        return -1;
    }
    let out = unsafe { std::slice::from_raw_parts_mut(buf as *mut u8, size) };
    let mut done = 0;
    while done < size {
        match src.read(&mut out[done..]) {
            Ok(0) => break,
            Ok(n) => done += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => return if done > 0 { done as isize } else { -1 },
        }
    }
    // 0 bytes at/after the end: end of stream (-1 per the NDK docs).
    if done == 0 { -1 } else { done as isize }
}

unsafe extern "C" fn ds_get_size(userdata: *mut c_void) -> isize {
    let s = unsafe { &*(userdata as *const CustomSource) };
    s.len.map(|l| l as isize).unwrap_or(-1)
}

unsafe extern "C" fn ds_close(_userdata: *mut c_void) {}

enum Input {
    Fd(c_int),
    Custom { ds: *mut c_void, state: *mut CustomSource },
}

impl Drop for Input {
    fn drop(&mut self) {
        match *self {
            Input::Fd(fd) => unsafe {
                libc::close(fd);
            },
            Input::Custom { ds, state } => unsafe {
                if let Some(api) = data_source_api() {
                    (api.delete)(ds);
                }
                drop(Box::from_raw(state));
            },
        }
    }
}

/// Opens `uri` as a file descriptor, if it is a content URI or a path.
fn open_fd(uri: &str) -> Result<Option<c_int>, StreamError> {
    if let Some(path) = uri.strip_prefix("file://").or(uri.starts_with('/').then_some(uri)) {
        let c = CString::new(path).map_err(|_| unsupported("bad path"))?;
        let fd = unsafe { libc::open(c.as_ptr(), libc::O_RDONLY | libc::O_CLOEXEC) };
        if fd < 0 {
            return Err(StreamError::Io(std::io::Error::last_os_error()));
        }
        return Ok(Some(fd));
    }
    if uri.starts_with("content://") || uri.starts_with("android.resource://") {
        let fd = with_env(|env| {
            let resolver = content_resolver(env)?;
            let u = parse_uri(env, uri)?;
            let mode = env.new_string("r")?;
            let pfd = env
                .call_method(
                    &resolver,
                    "openFileDescriptor",
                    "(Landroid/net/Uri;Ljava/lang/String;)Landroid/os/ParcelFileDescriptor;",
                    &[JValue::Object(&u), JValue::Object(&mode)],
                )?
                .l()?;
            if pfd.is_null() {
                return Ok(-1);
            }
            env.call_method(&pfd, "detachFd", "()I", &[])?.i()
        })
        .map_err(|e| StreamError::Io(std::io::Error::other(format!("openFileDescriptor({uri}): {e}"))))?;
        if fd < 0 {
            return Err(StreamError::Io(std::io::Error::other(format!("openFileDescriptor({uri}) returned null"))));
        }
        return Ok(Some(fd));
    }
    Ok(None)
}

// ---------------------------------------------------------------------------------------------
// The stream
// ---------------------------------------------------------------------------------------------

struct CodecStream {
    extractor: *mut ndk::AMediaExtractor,
    codec: *mut ndk::AMediaCodec,
    _input: Input,
    mime: String,
    format: StreamFormat,
    pcm_float: bool,
    /// Frames trimmed at the start (encoder delay), in the decoder's output timeline.
    delay: u64,
    /// Frames trimmed at the end.
    padding: u64,
    duration_frames: Option<u64>,
    /// Position (valid timeline) of the next frame the codec will output, once known.
    position: Option<i64>,
    /// Frames to discard to reach a seek target (valid timeline).
    target: i64,
    input_done: bool,
    output_done: bool,
    /// Held back output (`padding` frames) so the end padding can be dropped at EOS.
    tail: Vec<f32>,
    preroll_us: i64,
    /// Frames a freshly configured decoder drops from its first output while keeping the first
    /// input's timestamp (the Opus decoder trims its pre-skip / codec delay, `csd-1`).
    fresh_discard: i64,
    /// The track format the codec was configured with (for re-configuring on seek).
    track_format: *mut ndk::AMediaFormat,
}

// SAFETY: AMediaExtractor/AMediaCodec may be used from any thread, one at a time; the stream
// is owned by the engine thread.
unsafe impl Send for CodecStream {}

impl Drop for CodecStream {
    fn drop(&mut self) {
        unsafe {
            if !self.codec.is_null() {
                ndk::AMediaCodec_stop(self.codec);
                ndk::AMediaCodec_delete(self.codec);
            }
            if !self.extractor.is_null() {
                ndk::AMediaExtractor_delete(self.extractor);
            }
            if !self.track_format.is_null() {
                ndk::AMediaFormat_delete(self.track_format);
            }
        }
    }
}

impl CodecStream {
    fn open(media: &dyn TrackMedia) -> Result<Self, StreamError> {
        let uri = media.uri();
        let extractor = unsafe { ndk::AMediaExtractor_new() };
        if extractor.is_null() {
            return Err(decode_err("AMediaExtractor_new"));
        }
        // From here on `guard` deletes the extractor on error.
        struct Guard(*mut ndk::AMediaExtractor);
        impl Drop for Guard {
            fn drop(&mut self) {
                if !self.0.is_null() {
                    unsafe { ndk::AMediaExtractor_delete(self.0) };
                }
            }
        }
        // Declared before the extractor guard so that on an error return (locals drop in reverse
        // order) the extractor is deleted *before* its data source: a custom AMediaDataSource
        // freed first would leave the extractor reading through dangling userdata.
        // (Drop order follows the declaration, even though it is only assigned below.)
        let mut input_slot: Option<Input>;
        let mut guard = Guard(extractor);
        match open_fd(uri)? {
            Some(fd) => {
                input_slot = Some(Input::Fd(fd));
                let len = unsafe {
                    let mut st: libc::stat = std::mem::zeroed();
                    if libc::fstat(fd, &mut st) == 0 && st.st_size > 0 { st.st_size as i64 } else { i64::MAX }
                };
                let s = unsafe { ndk::AMediaExtractor_setDataSourceFd(extractor, fd, 0, len) };
                if s.0 != 0 {
                    return Err(unsupported(format!("AMediaExtractor_setDataSourceFd: {}", s.0)));
                }
            }
            None => {
                let api = data_source_api().ok_or_else(|| unsupported("not a file or content URI, and AMediaDataSource needs API 28"))?;
                let source = media.open()?;
                let len = source.byte_len();
                let state = Box::into_raw(Box::new(CustomSource { source: Mutex::new(source), len }));
                unsafe {
                    let ds = (api.new)();
                    if ds.is_null() {
                        drop(Box::from_raw(state));
                        return Err(decode_err("AMediaDataSource_new"));
                    }
                    (api.set_userdata)(ds, state as *mut c_void);
                    (api.set_read_at)(ds, ds_read_at);
                    (api.set_get_size)(ds, ds_get_size);
                    (api.set_close)(ds, ds_close);
                    input_slot = Some(Input::Custom { ds, state });
                    let s = (api.set_custom)(extractor, ds);
                    if s.0 != 0 {
                        return Err(unsupported(format!("AMediaExtractor_setDataSourceCustom: {}", s.0)));
                    }
                }
            }
        }

        // First audio track.
        let count = unsafe { ndk::AMediaExtractor_getTrackCount(extractor) };
        let mut found = None;
        for i in 0..count {
            let f = unsafe { ndk::AMediaExtractor_getTrackFormat(extractor, i) };
            if f.is_null() {
                continue;
            }
            let mime = get_string(f, c"mime");
            if mime.as_deref().is_some_and(|m| m.starts_with("audio/")) {
                found = Some((i, f, mime.unwrap()));
                break;
            }
            unsafe { ndk::AMediaFormat_delete(f) };
        }
        let Some((index, track_format, mime)) = found else {
            return Err(unsupported("no audio track"));
        };
        struct FormatGuard(*mut ndk::AMediaFormat);
        impl Drop for FormatGuard {
            fn drop(&mut self) {
                unsafe { ndk::AMediaFormat_delete(self.0) };
            }
        }
        let _fg = FormatGuard(track_format);
        ok(unsafe { ndk::AMediaExtractor_selectTrack(extractor, index) }, "selectTrack")?;

        let rate = get_i32(track_format, c"sample-rate").unwrap_or(0);
        let channels = get_i32(track_format, c"channel-count").unwrap_or(0);
        if rate <= 0 || channels <= 0 {
            return Err(unsupported(format!("{mime}: no sample rate / channel count")));
        }
        let duration_us = get_i64(track_format, c"durationUs");
        let is_opus = mime == "audio/opus";
        // The Opus decoder drops the pre-skip itself (from csd-1, see `fresh_discard`), so an
        // encoder delay on top of it must not be trimmed again.
        let delay = if is_opus { 0 } else { get_i32(track_format, c"encoder-delay").unwrap_or(0).max(0) as u64 };
        let padding = get_i32(track_format, c"encoder-padding").unwrap_or(0).max(0) as u64;
        // We trim delay and padding ourselves, at the start and after every seek alike. Left in
        // the format, the framework would *also* trim them (its skip-cut buffer, applied after
        // each configure, i.e. at the start and after our seek re-configure), cutting real audio
        // and shifting positions.
        unsafe {
            ndk::AMediaFormat_setInt32(track_format, c"encoder-delay".as_ptr(), 0);
            ndk::AMediaFormat_setInt32(track_format, c"encoder-padding".as_ptr(), 0);
        }

        let cmime = CString::new(mime.clone()).unwrap();
        let codec = unsafe { ndk::AMediaCodec_createDecoderByType(cmime.as_ptr()) };
        if codec.is_null() {
            return Err(unsupported(format!("no decoder for {mime}")));
        }
        // Ask for float output (honoured by most software decoders on API 24+).
        unsafe { ndk::AMediaFormat_setInt32(track_format, c"pcm-encoding".as_ptr(), ENCODING_PCM_FLOAT) };
        let mut status = unsafe { ndk::AMediaCodec_configure(codec, track_format, std::ptr::null_mut(), std::ptr::null_mut(), 0) };
        if status.0 != 0 {
            // Retry with the decoder's default (16-bit) output.
            unsafe { ndk::AMediaFormat_setInt32(track_format, c"pcm-encoding".as_ptr(), ENCODING_PCM_16BIT) };
            status = unsafe { ndk::AMediaCodec_configure(codec, track_format, std::ptr::null_mut(), std::ptr::null_mut(), 0) };
        }
        if status.0 != 0 || unsafe { ndk::AMediaCodec_start(codec) }.0 != 0 {
            unsafe { ndk::AMediaCodec_delete(codec) };
            return Err(unsupported(format!("configuring the {mime} decoder failed ({})", status.0)));
        }
        let Some(input) = input_slot.take() else {
            unsafe { ndk::AMediaCodec_delete(codec) };
            return Err(decode_err("no data source"));
        };
        // From here on the stream owns everything (its Drop deletes the extractor before the
        // `_input` field is dropped).
        guard.0 = std::ptr::null_mut();
        std::mem::forget(_fg);
        let csd_ns = |key: &CStr| -> Option<i64> {
            let mut data: *mut c_void = std::ptr::null_mut();
            let mut size = 0usize;
            (unsafe { ndk::AMediaFormat_getBuffer(track_format, key.as_ptr(), &mut data, &mut size) } && size == 8)
                .then(|| i64::from_le_bytes(unsafe { std::slice::from_raw_parts(data as *const u8, 8) }.try_into().unwrap()))
        };
        let mut fresh_discard = 0;
        if is_opus {
            let delay_ns = csd_ns(c"csd-1");
            log::debug!("opus codec delay {delay_ns:?} ns, seek pre-roll {:?} ns", csd_ns(c"csd-2"));
            fresh_discard = delay_ns.map(|ns| ((ns as i128 * rate as i128 + 500_000_000) / 1_000_000_000) as i64).unwrap_or(0);
        }

        let duration_frames = duration_us
            .filter(|d| *d > 0)
            .map(|d| ((d as i128 * rate as i128 / 1_000_000) as u64).saturating_sub(delay + padding));
        let preroll_us = if is_opus { OPUS_PREROLL_US } else { OTHER_PREROLL_US };
        Ok(Self {
            extractor,
            codec,
            _input: input,
            mime,
            format: StreamFormat { sample_rate: rate as u32, channels: channels as u16 },
            pcm_float: false,
            delay,
            padding,
            duration_frames,
            // The decoder's first `delay` frames precede the valid timeline: `drain_output`
            // skips them like any other frames before the target.
            position: Some(-(delay as i64)),
            target: 0,
            input_done: false,
            output_done: false,
            tail: Vec::new(),
            preroll_us,
            fresh_discard,
            track_format,
        })
    }

    fn feed_input(&mut self) -> Result<(), StreamError> {
        while !self.input_done {
            let idx = unsafe { ndk::AMediaCodec_dequeueInputBuffer(self.codec, 0) };
            if idx < 0 {
                return Ok(());
            }
            let mut cap = 0usize;
            let buf = unsafe { ndk::AMediaCodec_getInputBuffer(self.codec, idx as usize, &mut cap) };
            if buf.is_null() {
                return Err(decode_err("getInputBuffer returned null"));
            }
            let size = unsafe { ndk::AMediaExtractor_readSampleData(self.extractor, buf, cap) };
            if size < 0 {
                self.input_done = true;
                let flags = ndk::AMEDIACODEC_BUFFER_FLAG_END_OF_STREAM;
                ok(unsafe { ndk::AMediaCodec_queueInputBuffer(self.codec, idx as usize, 0, 0, 0, flags) }, "queueInputBuffer(EOS)")?;
                return Ok(());
            }
            let time = unsafe { ndk::AMediaExtractor_getSampleTime(self.extractor) }.max(0) as u64;
            ok(unsafe { ndk::AMediaCodec_queueInputBuffer(self.codec, idx as usize, 0, size as usize, time, 0) }, "queueInputBuffer")?;
            unsafe { ndk::AMediaExtractor_advance(self.extractor) };
        }
        Ok(())
    }

    fn update_output_format(&mut self) {
        let f = unsafe { ndk::AMediaCodec_getOutputFormat(self.codec) };
        if f.is_null() {
            return;
        }
        if let Some(r) = get_i32(f, c"sample-rate").filter(|r| *r > 0) {
            self.format.sample_rate = r as u32;
        }
        if let Some(c) = get_i32(f, c"channel-count").filter(|c| *c > 0) {
            self.format.channels = c as u16;
        }
        self.pcm_float = get_i32(f, c"pcm-encoding") == Some(ENCODING_PCM_FLOAT);
        log::debug!(
            "decoder output format: {} Hz, {} ch, {}",
            self.format.sample_rate,
            self.format.channels,
            if self.pcm_float { "float" } else { "pcm16" }
        );
        unsafe { ndk::AMediaFormat_delete(f) };
    }

    /// Appends one output buffer's valid samples to `out`. Returns whether output progressed.
    fn drain_output(&mut self, out: &mut Vec<f32>) -> Result<bool, StreamError> {
        let mut info = ndk::AMediaCodecBufferInfo { offset: 0, size: 0, presentationTimeUs: 0, flags: 0 };
        let idx = unsafe { ndk::AMediaCodec_dequeueOutputBuffer(self.codec, &mut info, CODEC_TIMEOUT_US) };
        if idx == ndk::AMEDIACODEC_INFO_OUTPUT_FORMAT_CHANGED as isize {
            self.update_output_format();
            return Ok(true);
        }
        if idx < 0 {
            return Ok(false);
        }
        let ch = self.format.channels.max(1) as usize;
        let mut cap = 0usize;
        let buf = unsafe { ndk::AMediaCodec_getOutputBuffer(self.codec, idx as usize, &mut cap) };
        let mut samples: Vec<f32> = Vec::new();
        if !buf.is_null() && info.size > 0 {
            let bytes = unsafe { std::slice::from_raw_parts(buf.add(info.offset as usize), info.size as usize) };
            if self.pcm_float {
                samples.extend(bytes.as_chunks::<4>().0.iter().map(|b| f32::from_le_bytes(*b)));
            } else {
                samples.extend(bytes.as_chunks::<2>().0.iter().map(|b| i16::from_le_bytes(*b) as f32 / 32768.0));
            }
        }
        unsafe { ndk::AMediaCodec_releaseOutputBuffer(self.codec, idx as usize, false) };
        if info.flags & ndk::AMEDIACODEC_BUFFER_FLAG_END_OF_STREAM != 0 {
            self.output_done = true;
        }
        let frames = (samples.len() / ch) as i64;
        if frames > 0 {
            // Position of this buffer's first frame on the valid timeline.
            let start = match self.position {
                Some(p) => p,
                None => {
                    // Round: extractor times are floor(frames * 1e6 / rate).
                    let t = (info.presentationTimeUs as i128 * self.format.sample_rate as i128 + 500_000) / 1_000_000;
                    log::debug!("first output after seek: pts {} us, {frames} frames, target {}", info.presentationTimeUs, self.target);
                    t as i64 - self.delay as i64 + self.fresh_discard
                }
            };
            self.position = Some(start + frames);
            // Discard what precedes the seek target (and the encoder delay: negative frames).
            let skip = (self.target.max(0) - start).clamp(0, frames) as usize;
            self.emit(&samples[skip * ch..frames as usize * ch], out);
        }
        if self.output_done {
            // Drop the end padding still held back.
            self.tail.clear();
        }
        Ok(true)
    }

    /// Outputs `samples`, holding back the last `padding` frames.
    fn emit(&mut self, samples: &[f32], out: &mut Vec<f32>) {
        if self.padding == 0 {
            out.extend_from_slice(samples);
            return;
        }
        let hold = self.padding as usize * self.format.channels.max(1) as usize;
        self.tail.extend_from_slice(samples);
        if self.tail.len() > hold {
            let n = self.tail.len() - hold;
            out.extend(self.tail.drain(..n));
        }
    }
}

impl DecodedStream for CodecStream {
    fn format(&self) -> StreamFormat {
        self.format
    }

    fn duration_frames(&self) -> Option<u64> {
        self.duration_frames
    }

    fn read(&mut self, out: &mut Vec<f32>) -> Result<bool, StreamError> {
        let start_len = out.len();
        let mut idle = 0;
        while !self.output_done && out.len() == start_len {
            self.feed_input()?;
            if self.drain_output(out)? {
                idle = 0;
            } else {
                idle += 1;
                if idle > 200 {
                    // ~2 s without output despite input: give up on this track.
                    return Err(decode_err(format!("{} decoder stalled", self.mime)));
                }
            }
        }
        Ok(!self.output_done || out.len() > start_len)
    }

    fn seek(&mut self, frame: u64) -> Result<(), StreamError> {
        let rate = self.format.sample_rate.max(1) as i64;
        let target = frame as i64;
        let decoder_frame = target + self.delay as i64;
        let us = (decoder_frame as i128 * 1_000_000 / rate as i128) as i64;
        let seek_us = (us - self.preroll_us).max(0);
        ok(
            unsafe { ndk::AMediaExtractor_seekTo(self.extractor, seek_us, ndk::SeekMode::AMEDIAEXTRACTOR_SEEK_PREVIOUS_SYNC) },
            "AMediaExtractor_seekTo",
        )?;
        // A flushed decoder may discard an unknown amount of output (the Opus decoder drops its
        // seek pre-roll) while keeping the input timestamps, which breaks frame accuracy. A
        // re-configured decoder behaves exactly like at the start of the file.
        unsafe {
            ndk::AMediaCodec_stop(self.codec);
            let s = ndk::AMediaCodec_configure(self.codec, self.track_format, std::ptr::null_mut(), std::ptr::null_mut(), 0);
            ok(s, "AMediaCodec_configure (seek)")?;
            ok(ndk::AMediaCodec_start(self.codec), "AMediaCodec_start (seek)")?;
        }
        self.input_done = false;
        self.output_done = false;
        self.tail.clear();
        self.target = target;
        // Seeking to the very start: positions are exact by counting from the start (as after
        // `open`, the encoder delay comes first). Otherwise take the position from the first
        // output buffer's timestamp.
        let sample_time = unsafe { ndk::AMediaExtractor_getSampleTime(self.extractor) };
        log::debug!("seek({frame}): extractor at {sample_time} us (asked {seek_us} us)");
        self.position = if seek_us == 0 && sample_time <= 0 { Some(-(self.delay as i64)) } else { None };
        if sample_time < 0 {
            // Past the end.
            self.output_done = true;
        }
        Ok(())
    }
}
