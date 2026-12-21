//! Test media generated on the device: a sine-tone WAV and an Ogg Opus file (encoded with the
//! NDK's `AMediaCodec` Opus encoder and muxed with `AMediaMuxer`, API 29+).

use std::ffi::{CStr, CString};
use std::io::Write;
use std::path::Path;

use ndk_sys as ndk;

/// Writes a 16-bit stereo WAV with a sine tone (with 20 ms fades).
pub fn write_sine_wav(path: &Path, rate: u32, freq: f32, seconds: f32) -> std::io::Result<()> {
    let pcm = sine_pcm16(rate, 2, freq, seconds);
    let data_len = (pcm.len() * 2) as u32;
    let mut f = std::io::BufWriter::new(std::fs::File::create(path)?);
    f.write_all(b"RIFF")?;
    f.write_all(&(36 + data_len).to_le_bytes())?;
    f.write_all(b"WAVEfmt ")?;
    f.write_all(&16u32.to_le_bytes())?;
    f.write_all(&1u16.to_le_bytes())?; // PCM
    f.write_all(&2u16.to_le_bytes())?;
    f.write_all(&rate.to_le_bytes())?;
    f.write_all(&(rate * 4).to_le_bytes())?;
    f.write_all(&4u16.to_le_bytes())?;
    f.write_all(&16u16.to_le_bytes())?;
    f.write_all(b"data")?;
    f.write_all(&data_len.to_le_bytes())?;
    for s in pcm {
        f.write_all(&s.to_le_bytes())?;
    }
    f.flush()
}

/// A linear chirp from `f0` to `f1` Hz (not periodic, so alignment checks are unambiguous).
pub fn chirp_pcm16(rate: u32, channels: usize, f0: f64, f1: f64, seconds: f64) -> Vec<i16> {
    let frames = (rate as f64 * seconds) as usize;
    let fade = (rate as f64 * 0.02) as usize;
    let mut out = Vec::with_capacity(frames * channels);
    for i in 0..frames {
        let t = i as f64 / rate as f64;
        let phase = 2.0 * std::f64::consts::PI * (f0 * t + (f1 - f0) * t * t / (2.0 * seconds));
        let env = (i.min(frames - 1 - i) as f64 / fade as f64).min(1.0);
        let s = (phase.sin() * 0.3 * env * 32767.0) as i16;
        for _ in 0..channels {
            out.push(s);
        }
    }
    out
}

pub fn sine_pcm16(rate: u32, channels: usize, freq: f32, seconds: f32) -> Vec<i16> {
    let frames = (rate as f32 * seconds) as usize;
    let fade = (rate as f32 * 0.02) as usize;
    let mut out = Vec::with_capacity(frames * channels);
    for i in 0..frames {
        let env = (i.min(frames - 1 - i) as f32 / fade as f32).min(1.0);
        let v = (2.0 * std::f32::consts::PI * freq * i as f32 / rate as f32).sin() * 0.3 * env;
        let s = (v * 32767.0) as i16;
        for _ in 0..channels {
            out.push(s);
        }
    }
    out
}

fn set_str(f: *mut ndk::AMediaFormat, k: &CStr, v: &str) {
    let v = CString::new(v).unwrap();
    unsafe { ndk::AMediaFormat_setString(f, k.as_ptr(), v.as_ptr()) };
}

fn set_i32(f: *mut ndk::AMediaFormat, k: &CStr, v: i32) {
    unsafe { ndk::AMediaFormat_setInt32(f, k.as_ptr(), v) };
}

pub const OPUS_RATE: u32 = 48_000;

/// Encodes 48 kHz stereo PCM to Ogg Opus with `AMediaMuxer`. Returns the number of PCM frames
/// encoded and the raw Opus packets (for [`write_ogg_opus`]).
pub fn write_opus(path: &Path, pcm: &[i16]) -> Result<(usize, Vec<Vec<u8>>), String> {
    let mut packets = Vec::new();
    const RATE: u32 = OPUS_RATE;
    const CH: usize = 2;
    let frames = pcm.len() / CH;
    unsafe {
        let codec = ndk::AMediaCodec_createEncoderByType(c"audio/opus".as_ptr());
        if codec.is_null() {
            return Err("no Opus encoder on this device".into());
        }
        let fmt = ndk::AMediaFormat_new();
        set_str(fmt, c"mime", "audio/opus");
        set_i32(fmt, c"sample-rate", RATE as i32);
        set_i32(fmt, c"channel-count", CH as i32);
        set_i32(fmt, c"bitrate", 96_000);
        let s = ndk::AMediaCodec_configure(codec, fmt, std::ptr::null_mut(), std::ptr::null_mut(), 1 /* ENCODE */);
        ndk::AMediaFormat_delete(fmt);
        if s.0 != 0 || ndk::AMediaCodec_start(codec).0 != 0 {
            ndk::AMediaCodec_delete(codec);
            return Err(format!("configuring the Opus encoder failed ({})", s.0));
        }
        let cpath = CString::new(path.to_string_lossy().as_bytes()).unwrap();
        let fd = libc::open(cpath.as_ptr(), libc::O_RDWR | libc::O_CREAT | libc::O_TRUNC | libc::O_CLOEXEC, 0o644);
        if fd < 0 {
            ndk::AMediaCodec_stop(codec);
            ndk::AMediaCodec_delete(codec);
            return Err(format!("open {}: {}", path.display(), std::io::Error::last_os_error()));
        }
        let muxer = ndk::AMediaMuxer_new(fd, ndk::OutputFormat::AMEDIAMUXER_OUTPUT_FORMAT_OGG);
        let result = (|| -> Result<(), String> {
            if muxer.is_null() {
                return Err("AMediaMuxer_new(OGG) failed".into());
            }
            let mut fed = 0usize; // samples (not frames)
            let mut input_done = false;
            let mut track: Option<usize> = None;
            let mut stalls = 0;
            loop {
                if !input_done {
                    let idx = ndk::AMediaCodec_dequeueInputBuffer(codec, 5_000);
                    if idx >= 0 {
                        let mut cap = 0usize;
                        let buf = ndk::AMediaCodec_getInputBuffer(codec, idx as usize, &mut cap);
                        let n = ((cap / 2 / CH) * CH).min(pcm.len() - fed).min(960 * CH * 4);
                        let pts = (fed / CH) as u64 * 1_000_000 / RATE as u64;
                        if n == 0 {
                            ndk::AMediaCodec_queueInputBuffer(codec, idx as usize, 0, 0, pts, ndk::AMEDIACODEC_BUFFER_FLAG_END_OF_STREAM);
                            input_done = true;
                        } else {
                            std::ptr::copy_nonoverlapping(pcm[fed..].as_ptr() as *const u8, buf, n * 2);
                            ndk::AMediaCodec_queueInputBuffer(codec, idx as usize, 0, n * 2, pts, 0);
                            fed += n;
                        }
                    }
                }
                let mut info = ndk::AMediaCodecBufferInfo { offset: 0, size: 0, presentationTimeUs: 0, flags: 0 };
                let idx = ndk::AMediaCodec_dequeueOutputBuffer(codec, &mut info, 5_000);
                if idx == ndk::AMEDIACODEC_INFO_OUTPUT_FORMAT_CHANGED as isize {
                    let of = ndk::AMediaCodec_getOutputFormat(codec);
                    let t = ndk::AMediaMuxer_addTrack(muxer, of);
                    ndk::AMediaFormat_delete(of);
                    if t < 0 {
                        return Err(format!("AMediaMuxer_addTrack failed ({t})"));
                    }
                    if ndk::AMediaMuxer_start(muxer).0 != 0 {
                        return Err("AMediaMuxer_start failed".into());
                    }
                    track = Some(t as usize);
                    continue;
                }
                if idx < 0 {
                    stalls += 1;
                    if stalls > 2000 {
                        return Err("encoder stalled".into());
                    }
                    continue;
                }
                stalls = 0;
                let mut cap = 0usize;
                let buf = ndk::AMediaCodec_getOutputBuffer(codec, idx as usize, &mut cap);
                let config = info.flags & 2 != 0; // BUFFER_FLAG_CODEC_CONFIG
                if !config && info.size > 0 {
                    let Some(t) = track else {
                        return Err("encoder output before its format".into());
                    };
                    packets.push(std::slice::from_raw_parts(buf.add(info.offset as usize), info.size as usize).to_vec());
                    let s = ndk::AMediaMuxer_writeSampleData(muxer, t, buf, &info);
                    if s.0 != 0 {
                        return Err(format!("AMediaMuxer_writeSampleData failed ({})", s.0));
                    }
                }
                ndk::AMediaCodec_releaseOutputBuffer(codec, idx as usize, false);
                if info.flags & ndk::AMEDIACODEC_BUFFER_FLAG_END_OF_STREAM != 0 {
                    return Ok(());
                }
            }
        })();
        if !muxer.is_null() {
            ndk::AMediaMuxer_stop(muxer);
            ndk::AMediaMuxer_delete(muxer);
        }
        ndk::AMediaCodec_stop(codec);
        ndk::AMediaCodec_delete(codec);
        libc::close(fd);
        result.map(|_| (frames, packets))
    }
}

// ---------------------------------------------------------------------------------------------
// A minimal, spec-conformant Ogg Opus writer (RFC 7845), as a reference independent of
// AMediaMuxer: one packet per page, granule = end of the page's audio + pre-skip.
// ---------------------------------------------------------------------------------------------

fn ogg_crc(data: &[u8]) -> u32 {
    let mut crc = 0u32;
    for &b in data {
        crc ^= (b as u32) << 24;
        for _ in 0..8 {
            crc = if crc & 0x8000_0000 != 0 { (crc << 1) ^ 0x04c1_1db7 } else { crc << 1 };
        }
    }
    crc
}

fn ogg_page(out: &mut Vec<u8>, serial: u32, seq: u32, granule: i64, flags: u8, packet: &[u8]) {
    let mut lacing = Vec::new();
    let mut left = packet.len();
    loop {
        let n = left.min(255);
        lacing.push(n as u8);
        left -= n;
        if n < 255 {
            break;
        }
    }
    let start = out.len();
    out.extend_from_slice(b"OggS");
    out.push(0);
    out.push(flags);
    out.extend_from_slice(&granule.to_le_bytes());
    out.extend_from_slice(&serial.to_le_bytes());
    out.extend_from_slice(&seq.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.push(lacing.len() as u8);
    out.extend_from_slice(&lacing);
    out.extend_from_slice(packet);
    let crc = ogg_crc(&out[start..]);
    out[start + 22..start + 26].copy_from_slice(&crc.to_le_bytes());
}

/// Opus packet duration in 48 kHz samples (RFC 6716 §3.1).
fn opus_packet_samples(p: &[u8]) -> u32 {
    if p.is_empty() {
        return 0;
    }
    let config = p[0] >> 3;
    let frame = match config {
        0..=11 => [480, 960, 1920, 2880][(config & 3) as usize],
        12..=15 => [480, 960][(config & 1) as usize],
        _ => [120, 240, 480, 960][(config & 3) as usize],
    };
    let count = match p[0] & 3 {
        0 => 1,
        1 | 2 => 2,
        _ => p.get(1).map(|b| (b & 0x3f) as u32).unwrap_or(0),
    };
    frame * count
}

/// Writes `packets` as Ogg Opus (stereo, 48 kHz) with `pre_skip` and the exact end trimming for
/// `total_frames` valid frames.
pub fn write_ogg_opus(path: &Path, packets: &[Vec<u8>], pre_skip: u16, total_frames: u64) -> std::io::Result<()> {
    let serial = 0x436f_7665;
    let mut out = Vec::new();
    let mut head = b"OpusHead".to_vec();
    head.push(1);
    head.push(2);
    head.extend_from_slice(&pre_skip.to_le_bytes());
    head.extend_from_slice(&OPUS_RATE.to_le_bytes());
    head.extend_from_slice(&0i16.to_le_bytes());
    head.push(0);
    ogg_page(&mut out, serial, 0, 0, 0x02, &head);
    let mut tags = b"OpusTags".to_vec();
    tags.extend_from_slice(&4u32.to_le_bytes());
    tags.extend_from_slice(b"demo");
    tags.extend_from_slice(&0u32.to_le_bytes());
    ogg_page(&mut out, serial, 1, 0, 0, &tags);
    let end = total_frames as i64 + pre_skip as i64;
    let mut granule = 0i64;
    for (i, p) in packets.iter().enumerate() {
        granule += opus_packet_samples(p) as i64;
        let last = i + 1 == packets.len();
        let g = if last { granule.min(end) } else { granule };
        ogg_page(&mut out, serial, 2 + i as u32, g, if last { 0x04 } else { 0 }, p);
    }
    std::fs::write(path, out)
}
