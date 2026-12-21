//! Play audio files through the desktop output (WASAPI; Windows only).
//!
//! ```text
//! cargo run -p playback --features desktop --example play -- [--shuffle] [--repeat] FILE...
//! ```
//!
//! Commands on stdin: `n` next, `p` previous, `space`/`t` toggle pause, `s <seconds>` seek,
//! `f`/`b` step forward/back 10 s, `r` cycle repeat, `x` toggle shuffle, `v <0..1>` volume,
//! `q` quit.

use std::io::{self, BufRead};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use playback::*;

struct FileTrack {
    path: PathBuf,
    uri: String,
    uid: String,
    duration_ms: u64,
}

impl TrackMedia for FileTrack {
    fn uri(&self) -> &str {
        &self.uri
    }

    fn open(&self) -> io::Result<Box<dyn MediaSource>> {
        Ok(Box::new(std::fs::File::open(&self.path)?))
    }
}

impl Track for FileTrack {
    fn uid(&self) -> &str {
        &self.uid
    }

    fn duration_ms(&self) -> u64 {
        self.duration_ms
    }

    fn replay_gain(&self) -> ReplayGainAdjustment {
        ReplayGainAdjustment::default()
    }

    fn album_uid(&self) -> Option<&str> {
        None
    }
}

struct Host;

impl PlaybackHost<FileTrack> for Host {
    fn library_ready(&self) -> bool {
        true
    }
    fn resolve_track(&self, _: &str) -> Option<Arc<FileTrack>> {
        None
    }
    fn resolve_parent(&self, _: &str) -> Option<Parent> {
        None
    }
    fn shuffle_all(&self) -> Option<PlaybackCommand<FileTrack>> {
        None
    }
    fn open_uri(&self, _: &str, _: bool) -> Option<PlaybackCommand<FileTrack>> {
        None
    }
}

/// Probe a file's duration by decoding its header.
fn probe_duration(track: &FileTrack) -> u64 {
    match engine::open_stream(track, None) {
        Ok(stream) => {
            let format = stream.format();
            stream
                .duration_frames()
                .map_or(0, |f| f * 1000 / format.sample_rate.max(1) as u64)
        }
        Err(e) => {
            eprintln!("warning: {}: {e}", track.uri);
            0
        }
    }
}

struct Printer;

impl PlaybackListener<FileTrack> for Printer {
    fn on_index_moved(&self, index: Option<usize>) {
        println!("-> index {index:?}");
    }
    fn on_new_playback(&self, _: Option<&Parent>, queue: &QueueList<FileTrack>, index: Option<usize>, shuffled: bool) {
        println!("new playback: {} songs, index {index:?}, shuffled {shuffled}", queue.len());
        for (i, t) in queue.iter().enumerate() {
            println!("  {i:>3} {}", t.uri);
        }
    }
    fn on_progression_changed(&self, p: Progression) {
        println!("   {} at {:.1}s", if p.is_playing { "playing" } else { "paused" }, p.elapsed_position_ms() as f64 / 1000.0);
    }
    fn on_playback_error(&self, uid: &str, message: &str) {
        eprintln!("error playing {uid}: {message}");
    }
    fn on_repeat_mode_changed(&self, mode: RepeatMode) {
        println!("   repeat {mode:?}");
    }
}

fn main() {
    let mut shuffle = false;
    let mut repeat = false;
    let mut files = Vec::new();
    for arg in std::env::args().skip(1) {
        match arg.as_str() {
            "--shuffle" => shuffle = true,
            "--repeat" => repeat = true,
            _ => files.push(PathBuf::from(arg)),
        }
    }
    if files.is_empty() {
        eprintln!("usage: play [--shuffle] [--repeat] FILE...");
        std::process::exit(2);
    }
    let tracks: Vec<Arc<FileTrack>> = files
        .into_iter()
        .enumerate()
        .map(|(i, path)| {
            let uri = path.to_string_lossy().into_owned();
            let mut t = FileTrack { path, uri, uid: format!("file:{i}"), duration_ms: 0 };
            t.duration_ms = probe_duration(&t);
            Arc::new(t)
        })
        .collect();

    let sink = DesktopSink::new().expect("no audio output device");
    let manager = PlaybackStateManager::new(Box::new(sink), Arc::new(Host), PlaybackConfig::default());
    manager.add_listener(Arc::new(Printer));
    if repeat {
        manager.set_repeat_mode(RepeatMode::All);
    }
    manager.play(PlaybackCommand::new(None, None, tracks, shuffle).expect("no tracks"));

    let stdin = io::stdin();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        let mut parts = line.split_whitespace();
        match parts.next().unwrap_or("t") {
            "n" => manager.next(),
            "p" => manager.prev(),
            "t" => manager.toggle_playing(),
            "f" => manager.step_forward(),
            "b" => manager.step_backwards(),
            "r" => manager.toggle_repeat_mode(),
            "x" => manager.toggle_shuffled(),
            "s" => {
                if let Some(secs) = parts.next().and_then(|s| s.parse::<f64>().ok()) {
                    manager.seek_to((secs * 1000.0) as u64);
                }
            }
            "v" => {
                if let Some(v) = parts.next().and_then(|s| s.parse::<f32>().ok()) {
                    manager.set_volume(v);
                }
            }
            "q" => break,
            other => println!("unknown command {other:?}"),
        }
    }
    manager.set_playing(false);
    std::thread::sleep(Duration::from_millis(100));
}
