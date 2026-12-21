//! Shared fixtures: a small library of generated, ID3-tagged WAV files and a runtime over it.
//! Nothing binary is committed; files are written into Cargo's integration-test temp dir.

#![allow(dead_code)]

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use coverture_core::desktop::DesktopPlatform;
use coverture_core::runtime::AppRuntime;
use coverture_core::settings::SafLocations;
use lofty::config::{ParseOptions, WriteOptions};
use lofty::file::AudioFile;
use lofty::id3::v2::{Frame, FrameId, Id3v2Tag, TextInformationFrame, TimestampFrame};
use lofty::tag::items::Timestamp;
use lofty::iff::wav::WavFile;
use lofty::TextEncoding;
use musikr::{AlbumId, ArtistId, GenreId, Library, SongId};
use playback::{NullSink, PlaybackConfig};

/// A fresh, empty directory under Cargo's integration-test temp dir.
pub fn temp_dir(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("coverture-core-tests").join(name);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// PCM WAV, mono 16-bit 8 kHz, `seconds` of silence.
pub fn wav(seconds: u32) -> Vec<u8> {
    let data_len = seconds * 16000;
    let mut out = Vec::new();
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(4 + 8 + 16 + 8 + data_len).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&8000u32.to_le_bytes());
    out.extend_from_slice(&16000u32.to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    out.resize(out.len() + data_len as usize, 0);
    out
}

/// One fixture song.
pub struct Fixture {
    pub file: &'static str,
    pub title: &'static str,
    pub artist: &'static str,
    pub album: &'static str,
    pub year: u32,
    pub track: u32,
    pub disc: u32,
    pub genre: &'static str,
    pub seconds: u32,
}

/// The standard library.
pub const LIBRARY: &[Fixture] = &[
    Fixture { file: "beatles/01.wav", title: "Come Together", artist: "The Beatles", album: "Abbey Road", year: 1969, track: 1, disc: 1, genre: "Rock", seconds: 4 },
    Fixture { file: "beatles/02.wav", title: "Something", artist: "The Beatles", album: "Abbey Road", year: 1969, track: 2, disc: 1, genre: "Rock", seconds: 3 },
    Fixture { file: "radiohead/01.wav", title: "Burn the Witch", artist: "Radiohead", album: "A Moon Shaped Pool", year: 2016, track: 1, disc: 1, genre: "Alternative", seconds: 5 },
    Fixture { file: "radiohead/02.wav", title: "Daydreaming", artist: "Radiohead", album: "A Moon Shaped Pool", year: 2016, track: 2, disc: 1, genre: "Alternative", seconds: 2 },
    Fixture { file: "altj/01.wav", title: "Intro", artist: "alt-J", album: "An Awesome Wave", year: 2012, track: 1, disc: 1, genre: "Alternative", seconds: 1 },
    Fixture { file: "altj/02.wav", title: "Track 2", artist: "alt-J", album: "An Awesome Wave", year: 2012, track: 2, disc: 1, genre: "Alternative", seconds: 6 },
    Fixture { file: "altj/10.wav", title: "Track 10", artist: "alt-J", album: "An Awesome Wave", year: 2012, track: 10, disc: 2, genre: "Alternative", seconds: 7 },
    Fixture { file: "misc/cafe.wav", title: "Café del Mar", artist: "Energy 52", album: "Café del Mar", year: 1993, track: 1, disc: 1, genre: "Trance", seconds: 3 },
];

/// Write one tagged WAV.
pub fn write_song(root: &Path, f: &Fixture) {
    let path = root.join(f.file);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::File::create(&path).unwrap().write_all(&wav(f.seconds)).unwrap();
    let mut file = fs::OpenOptions::new().read(true).write(true).open(&path).unwrap();
    let mut w = WavFile::read_from(&mut file, ParseOptions::new()).expect("parse wav");
    let mut t = Id3v2Tag::new();
    let text = |id: &'static str, v: String| {
        Frame::Text(TextInformationFrame::new(FrameId::new(id).unwrap(), TextEncoding::UTF8, v))
    };
    t.insert(text("TIT2", f.title.into()));
    t.insert(text("TPE1", f.artist.into()));
    t.insert(text("TPE2", f.artist.into()));
    t.insert(text("TALB", f.album.into()));
    t.insert(Frame::Timestamp(TimestampFrame::new(
        FrameId::new("TDRC").unwrap(),
        TextEncoding::UTF8,
        Timestamp { year: f.year as u16, ..Default::default() },
    )));
    t.insert(text("TRCK", f.track.to_string()));
    t.insert(text("TPOS", f.disc.to_string()));
    t.insert(text("TCON", f.genre.into()));
    w.set_id3v2(t);
    use std::io::{Seek, SeekFrom};
    file.seek(SeekFrom::Start(0)).unwrap();
    w.save_to(&mut file, WriteOptions::default()).expect("write wav");
}

/// Write the standard library into `root`.
pub fn write_library(root: &Path) {
    for f in LIBRARY {
        write_song(root, f);
    }
}

/// A test environment: data dir + music dir.
pub struct Env {
    pub data: PathBuf,
    pub music: PathBuf,
}

impl Env {
    /// Create the directories and the library.
    pub fn new(name: &str) -> Env {
        let root = temp_dir(name);
        let env = Env { data: root.join("data"), music: root.join("music") };
        fs::create_dir_all(&env.data).unwrap();
        write_library(&env.music);
        env
    }

    /// A runtime (not started) pointing at the music folder, with a real-time null sink.
    pub fn runtime(&self) -> (AppRuntime, Arc<DesktopPlatform>) {
        let platform =
            Arc::new(DesktopPlatform::new(&self.data).with_sink(|| Box::new(NullSink::realtime(1.0, Duration::from_millis(20)))));
        let rt = AppRuntime::with_config(
            platform.clone(),
            PlaybackConfig { shuffle_seed: Some(7), save_delay: Duration::from_millis(50), ..Default::default() },
        )
        .unwrap();
        let q = SafLocations { sources: vec![self.music.to_string_lossy().into_owned()], ..Default::default() };
        if rt.settings().saf_locations() != q {
            rt.settings().set_saf_locations(&q);
        }
        (rt, platform)
    }

    /// A started runtime with the library loaded.
    pub fn started(&self) -> (AppRuntime, Arc<DesktopPlatform>) {
        let (rt, p) = self.runtime();
        rt.start();
        rt.music().wait_for_index();
        assert_eq!(rt.library().expect("library loaded").songs().len(), LIBRARY.len());
        (rt, p)
    }
}

/// Wait for a condition (panics after `timeout`).
pub fn wait_until(what: &str, timeout: Duration, mut cond: impl FnMut() -> bool) {
    let start = Instant::now();
    while !cond() {
        assert!(start.elapsed() < timeout, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

pub fn song(lib: &Library, title: &str) -> SongId {
    SongId(lib.songs().iter().position(|s| s.name.raw() == Some(title)).unwrap_or_else(|| panic!("no song {title}")) as u32)
}

pub fn album(lib: &Library, name: &str) -> AlbumId {
    AlbumId(lib.albums().iter().position(|s| s.name.raw() == Some(name)).unwrap_or_else(|| panic!("no album {name}")) as u32)
}

pub fn all_songs(lib: &Library) -> Vec<SongId> {
    (0..lib.songs().len() as u32).map(SongId).collect()
}
pub fn all_albums(lib: &Library) -> Vec<AlbumId> {
    (0..lib.albums().len() as u32).map(AlbumId).collect()
}
pub fn all_artists(lib: &Library) -> Vec<ArtistId> {
    (0..lib.artists().len() as u32).map(ArtistId).collect()
}
pub fn all_genres(lib: &Library) -> Vec<GenreId> {
    (0..lib.genres().len() as u32).map(GenreId).collect()
}

pub fn song_names(lib: &Library, ids: &[SongId]) -> Vec<String> {
    ids.iter().map(|i| lib.song(*i).name.raw().unwrap_or("?").to_owned()).collect()
}
pub fn album_names(lib: &Library, ids: &[AlbumId]) -> Vec<String> {
    ids.iter().map(|i| lib.album(*i).name.raw().unwrap_or("?").to_owned()).collect()
}
pub fn artist_names(lib: &Library, ids: &[ArtistId]) -> Vec<String> {
    ids.iter().map(|i| lib.artist(*i).name.raw().unwrap_or("?").to_owned()).collect()
}
pub fn genre_names(lib: &Library, ids: &[GenreId]) -> Vec<String> {
    ids.iter().map(|i| lib.genre(*i).name.raw().unwrap_or("?").to_owned()).collect()
}
