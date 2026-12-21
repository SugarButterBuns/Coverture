#![allow(dead_code)]

use std::io::{self, Cursor};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use playback::{
    MediaSource, Parent, PlaybackCommand, PlaybackEvent, PlaybackHost, ReplayGainAdjustment, Track,
    TrackMedia,
};

/// A 16-bit PCM WAV whose samples encode a running frame counter: frame `i` of the *ramp* has the
/// value `(offset + i) % 32768` in every channel, so continuity and seek targets can be checked
/// exactly after decoding (`value / 32768.0`).
pub fn ramp_wav(sample_rate: u32, channels: u16, frames: u32, offset: u32) -> Vec<u8> {
    let data_len = frames * channels as u32 * 2;
    let mut v = Vec::with_capacity(44 + data_len as usize);
    v.extend_from_slice(b"RIFF");
    v.extend_from_slice(&(36 + data_len).to_le_bytes());
    v.extend_from_slice(b"WAVE");
    v.extend_from_slice(b"fmt ");
    v.extend_from_slice(&16u32.to_le_bytes());
    v.extend_from_slice(&1u16.to_le_bytes()); // PCM
    v.extend_from_slice(&channels.to_le_bytes());
    v.extend_from_slice(&sample_rate.to_le_bytes());
    v.extend_from_slice(&(sample_rate * channels as u32 * 2).to_le_bytes());
    v.extend_from_slice(&(channels * 2).to_le_bytes());
    v.extend_from_slice(&16u16.to_le_bytes());
    v.extend_from_slice(b"data");
    v.extend_from_slice(&data_len.to_le_bytes());
    for i in 0..frames {
        let s = ((offset + i) % 32768) as i16;
        for _ in 0..channels {
            v.extend_from_slice(&s.to_le_bytes());
        }
    }
    v
}

/// A sine WAV (16-bit).
pub fn sine_wav(sample_rate: u32, channels: u16, frames: u32, freq: f32, amp: f32) -> Vec<u8> {
    let data_len = frames * channels as u32 * 2;
    let mut v = Vec::new();
    v.extend_from_slice(b"RIFF");
    v.extend_from_slice(&(36 + data_len).to_le_bytes());
    v.extend_from_slice(b"WAVEfmt ");
    v.extend_from_slice(&16u32.to_le_bytes());
    v.extend_from_slice(&1u16.to_le_bytes());
    v.extend_from_slice(&channels.to_le_bytes());
    v.extend_from_slice(&sample_rate.to_le_bytes());
    v.extend_from_slice(&(sample_rate * channels as u32 * 2).to_le_bytes());
    v.extend_from_slice(&(channels * 2).to_le_bytes());
    v.extend_from_slice(&16u16.to_le_bytes());
    v.extend_from_slice(b"data");
    v.extend_from_slice(&data_len.to_le_bytes());
    for i in 0..frames {
        let t = i as f32 / sample_rate as f32;
        let s = ((t * freq * std::f32::consts::TAU).sin() * amp * 32767.0) as i16;
        for _ in 0..channels {
            v.extend_from_slice(&s.to_le_bytes());
        }
    }
    v
}

/// Decode a ramp sample back to its counter value.
pub fn ramp_value(sample: f32) -> u32 {
    (sample * 32768.0).round() as i32 as u32
}

pub struct TestTrack {
    pub uid: String,
    pub uri: String,
    pub data: Arc<[u8]>,
    pub duration_ms: u64,
    pub gain: ReplayGainAdjustment,
    pub album: Option<String>,
}

impl TestTrack {
    pub fn new(uid: &str, data: Vec<u8>, duration_ms: u64) -> Arc<Self> {
        Arc::new(Self {
            uid: uid.to_string(),
            uri: format!("mem://{uid}.wav"),
            data: data.into(),
            duration_ms,
            gain: ReplayGainAdjustment::default(),
            album: None,
        })
    }

    pub fn with_uri(uid: &str, uri: &str, data: Vec<u8>, duration_ms: u64) -> Arc<Self> {
        Arc::new(Self {
            uid: uid.to_string(),
            uri: uri.to_string(),
            data: data.into(),
            duration_ms,
            gain: ReplayGainAdjustment::default(),
            album: None,
        })
    }
}

impl TrackMedia for TestTrack {
    fn uri(&self) -> &str {
        &self.uri
    }

    fn open(&self) -> io::Result<Box<dyn MediaSource>> {
        Ok(Box::new(Cursor::new(self.data.clone())))
    }
}

impl Track for TestTrack {
    fn uid(&self) -> &str {
        &self.uid
    }

    fn duration_ms(&self) -> u64 {
        self.duration_ms
    }

    fn replay_gain(&self) -> ReplayGainAdjustment {
        self.gain
    }

    fn album_uid(&self) -> Option<&str> {
        self.album.as_deref()
    }
}

/// A library of tracks for `PlaybackHost`.
pub struct TestHost {
    pub tracks: Mutex<Vec<Arc<TestTrack>>>,
    pub ready: Mutex<bool>,
}

impl TestHost {
    pub fn new(tracks: Vec<Arc<TestTrack>>) -> Arc<Self> {
        Arc::new(Self { tracks: Mutex::new(tracks), ready: Mutex::new(true) })
    }
}

impl PlaybackHost<TestTrack> for TestHost {
    fn library_ready(&self) -> bool {
        *self.ready.lock().unwrap() && !self.tracks.lock().unwrap().is_empty()
    }

    fn resolve_track(&self, uid: &str) -> Option<Arc<TestTrack>> {
        self.tracks.lock().unwrap().iter().find(|t| t.uid == uid).cloned()
    }

    fn resolve_parent(&self, uid: &str) -> Option<Parent> {
        uid.strip_prefix("album:").map(|_| Parent::new(uid, playback::ParentKind::Album))
    }

    fn shuffle_all(&self) -> Option<PlaybackCommand<TestTrack>> {
        PlaybackCommand::new(None, None, self.tracks.lock().unwrap().clone(), true)
    }

    fn open_uri(&self, uri: &str, shuffled: bool) -> Option<PlaybackCommand<TestTrack>> {
        let tracks = self.tracks.lock().unwrap().clone();
        let song = tracks.iter().find(|t| t.uri == uri)?.clone();
        PlaybackCommand::new(Some(song), None, tracks, shuffled)
    }
}

/// `n` silent-ish 8 kHz mono tracks of `secs` seconds each (cheap, long-running for queue tests).
pub fn long_tracks(n: usize, secs: u32) -> Vec<Arc<TestTrack>> {
    let data: Arc<[u8]> = ramp_wav(8000, 1, 8000 * secs, 0).into();
    (0..n)
        .map(|i| {
            Arc::new(TestTrack {
                uid: format!("song{i}"),
                uri: format!("mem://song{i}.wav"),
                data: data.clone(),
                duration_ms: secs as u64 * 1000,
                gain: ReplayGainAdjustment::default(),
                album: None,
            })
        })
        .collect()
}

pub fn uids(queue: &[Arc<TestTrack>]) -> Vec<String> {
    queue.iter().map(|t| t.uid.clone()).collect()
}

/// Wait until an event matching `pred` arrives (returns it), or panic after `timeout`.
pub fn wait_event(
    rx: &Receiver<PlaybackEvent<TestTrack>>,
    timeout: Duration,
    mut pred: impl FnMut(&PlaybackEvent<TestTrack>) -> bool,
) -> PlaybackEvent<TestTrack> {
    let deadline = Instant::now() + timeout;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        match rx.recv_timeout(left) {
            Ok(e) if pred(&e) => return e,
            Ok(_) => {}
            Err(_) => panic!("timed out waiting for event"),
        }
    }
}

/// Poll `cond` until true or panic after `timeout`.
pub fn wait_until(timeout: Duration, mut cond: impl FnMut() -> bool) {
    let deadline = Instant::now() + timeout;
    while !cond() {
        if Instant::now() > deadline {
            panic!("condition not met in time");
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}
