//! A generated test library: tagged WAV files (playable tones) and FLAC files (tags and
//! pictures only: their audio frames are not decodable) with embedded covers, several albums,
//! artists and genres, a multi-disc album, a compilation, featured artists, an album without a
//! cover and non-ASCII names. Used by the real-mode screenshot harness and the binding tests.
//! Nothing binary is committed; [`write`] creates the files.

use std::fs;
use std::io::{Seek, SeekFrom, Write};
use std::path::Path;

use lofty::TextEncoding;
use lofty::config::{ParseOptions, WriteOptions};
use lofty::file::AudioFile;
use lofty::flac::FlacFile;
use lofty::id3::v2::{Frame, FrameId, Id3v2Tag, TextInformationFrame, TimestampFrame};
use lofty::iff::wav::WavFile;
use lofty::ogg::OggPictureStorage;
use lofty::ogg::tag::VorbisComments;
use lofty::picture::{MimeType, Picture, PictureType};
use lofty::tag::items::Timestamp;

/// One album of the library.
struct Album {
    dir: &'static str,
    title: &'static str,
    album_artist: &'static str,
    year: u16,
    genre: &'static str,
    /// Cover colours (none: no cover).
    cover: Option<([u8; 3], [u8; 3])>,
    flac: bool,
    compilation: bool,
    /// (title, artists, disc, seconds)
    tracks: &'static [(&'static str, &'static [&'static str], u32, u32)],
}

const ALBUMS: &[Album] = &[
    Album {
        dir: "Aurora Fields/Northern Lights",
        title: "Northern Lights",
        album_artist: "Aurora Fields",
        year: 2019,
        genre: "Ambient",
        cover: Some(([20, 110, 130], [120, 60, 170])),
        flac: false,
        compilation: false,
        tracks: &[
            ("Polar Drift", &["Aurora Fields"], 1, 42),
            ("Magnetosphere", &["Aurora Fields"], 1, 35),
            ("Solar Wind", &["Aurora Fields"], 1, 51),
            ("Ice Cathedral", &["Aurora Fields", "Lumen"], 1, 28),
            ("Green Veil", &["Aurora Fields"], 1, 63),
            ("Dawn at Tromsø", &["Aurora Fields"], 1, 47),
        ],
    },
    Album {
        dir: "Aurora Fields/Midnight Sun",
        title: "Midnight Sun",
        album_artist: "Aurora Fields",
        year: 2021,
        genre: "Ambient",
        cover: Some(([240, 160, 40], [190, 50, 60])),
        flac: false,
        compilation: false,
        tracks: &[
            ("Endless Day", &["Aurora Fields"], 1, 33),
            ("Horizon Line", &["Aurora Fields"], 1, 39),
            ("White Nights", &["Aurora Fields"], 1, 25),
        ],
    },
    Album {
        dir: "The Copper Kettles/Steam & Brass",
        title: "Steam & Brass",
        album_artist: "The Copper Kettles",
        year: 2015,
        genre: "Folk Rock",
        cover: Some(([170, 90, 40], [60, 40, 30])),
        flac: false,
        compilation: false,
        tracks: &[
            ("Boiler Room Blues", &["The Copper Kettles"], 1, 30),
            ("Whistle Stop", &["The Copper Kettles"], 1, 30),
            ("Gears and Gaskets", &["The Copper Kettles"], 1, 30),
            ("Pressure Valve", &["The Copper Kettles"], 1, 30),
            ("The Long Haul", &["The Copper Kettles"], 2, 30),
            ("Rust Never Sleeps", &["The Copper Kettles"], 2, 30),
            ("Last Train Home", &["The Copper Kettles"], 2, 30),
        ],
    },
    Album {
        dir: "Neon Harbor/City Pulse",
        title: "City Pulse",
        album_artist: "Neon Harbor",
        year: 2022,
        genre: "Electronic",
        cover: Some(([230, 40, 140], [30, 20, 90])),
        flac: false,
        compilation: false,
        tracks: &[
            ("Night Shift", &["Neon Harbor"], 1, 44),
            ("Skyline", &["Neon Harbor", "Marta Ruiz"], 1, 38),
            ("Subway Lights", &["Neon Harbor"], 1, 52),
            ("Overdrive", &["Neon Harbor"], 1, 36),
            ("Afterglow", &["Neon Harbor"], 1, 58),
        ],
    },
    Album {
        dir: "Compilations/Summer Mix 2023",
        title: "Summer Mix 2023",
        album_artist: "Various Artists",
        year: 2023,
        genre: "Pop",
        cover: Some(([250, 210, 60], [40, 170, 200])),
        flac: false,
        compilation: true,
        tracks: &[
            ("Beach Radio", &["Lumen"], 1, 31),
            ("Coastline", &["Neon Harbor"], 1, 29),
            ("Verano Azul", &["Marta Ruiz"], 1, 34),
            ("Heatwave", &["Aurora Fields"], 1, 27),
        ],
    },
    Album {
        dir: "Lumen/Glass Garden",
        title: "Glass Garden",
        album_artist: "Lumen",
        year: 2018,
        genre: "Pop",
        cover: None,
        flac: false,
        compilation: false,
        tracks: &[
            ("Prism", &["Lumen"], 1, 37),
            ("Greenhouse", &["Lumen"], 1, 41),
            ("Fragile Things", &["Lumen"], 1, 33),
            ("Sunroom", &["Lumen"], 1, 45),
        ],
    },
    Album {
        dir: "Marta Ruiz/Canciones del Sur",
        title: "Canciones del Sur",
        album_artist: "Marta Ruiz",
        year: 2010,
        genre: "Latin",
        cover: Some(([200, 60, 40], [250, 190, 90])),
        flac: true,
        compilation: false,
        tracks: &[
            ("Corazón de Sal", &["Marta Ruiz"], 1, 39),
            ("Andalucía", &["Marta Ruiz"], 1, 46),
            ("Niña del Mar", &["Marta Ruiz"], 1, 32),
        ],
    },
];

/// Number of songs [`write`] creates.
pub fn song_count() -> usize {
    ALBUMS.iter().map(|a| a.tracks.len()).sum()
}

/// A PNG cover: a diagonal gradient with concentric rings.
pub fn cover_png(a: [u8; 3], b: [u8; 3], size: u32) -> Vec<u8> {
    let img = image::RgbImage::from_fn(size, size, |x, y| {
        let t = (x + y) as f32 / (2 * size) as f32;
        let (cx, cy) = (x as f32 - size as f32 * 0.62, y as f32 - size as f32 * 0.38);
        let ring = (((cx * cx + cy * cy).sqrt() / (size as f32 / 9.0)) as u32 % 2) as f32 * 0.12;
        let ch = |i: usize| ((a[i] as f32 * (1.0 - t) + b[i] as f32 * t) * (1.0 - ring) + 255.0 * ring * 0.4) as u8;
        image::Rgb([ch(0), ch(1), ch(2)])
    });
    let mut out = std::io::Cursor::new(Vec::new());
    img.write_to(&mut out, image::ImageFormat::Png).expect("encode png");
    out.into_inner()
}

/// PCM WAV, mono 16-bit 8 kHz: a quiet tone (`seconds` long).
fn wav(seconds: u32, pitch: f32) -> Vec<u8> {
    let rate = 8000u32;
    let samples = seconds * rate;
    let data_len = samples * 2;
    let mut out = Vec::with_capacity(44 + data_len as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_len).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&rate.to_le_bytes());
    out.extend_from_slice(&(rate * 2).to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    for i in 0..samples {
        let v = ((i as f32 * pitch * std::f32::consts::TAU / rate as f32).sin() * 1200.0) as i16;
        out.extend_from_slice(&v.to_le_bytes());
    }
    out
}

/// FLAC with only a STREAMINFO block (stereo 16-bit 44.1 kHz, `seconds` long).
fn flac(seconds: u32) -> Vec<u8> {
    let mut out = b"fLaC".to_vec();
    out.push(0x80);
    out.extend_from_slice(&[0, 0, 34]);
    out.extend_from_slice(&4096u16.to_be_bytes());
    out.extend_from_slice(&4096u16.to_be_bytes());
    out.extend_from_slice(&[0, 0, 0, 0, 0, 0]);
    let total = 44100u64 * seconds as u64;
    let packed: u64 = (44100u64 << 44) | (1u64 << 41) | (15u64 << 36) | total;
    out.extend_from_slice(&packed.to_be_bytes());
    out.extend_from_slice(&[0u8; 16]);
    out.extend_from_slice(&[0xFF, 0xF8, 0x69, 0x08, 0x00, 0x00]);
    out
}

fn picture(png: &[u8]) -> Picture {
    Picture::unchecked(png.to_vec()).pic_type(PictureType::CoverFront).mime_type(MimeType::Png).build()
}

/// Write the library into `root` (created). Returns the number of songs.
pub fn write(root: &Path) -> std::io::Result<usize> {
    let mut n = 0;
    for (ai, album) in ALBUMS.iter().enumerate() {
        let dir = root.join(album.dir);
        fs::create_dir_all(&dir)?;
        let png = album.cover.map(|(a, b)| cover_png(a, b, 600));
        let discs = album.tracks.iter().map(|t| t.2).max().unwrap_or(1);
        let mut track_no = [0u32; 4];
        for (ti, (title, artists, disc, seconds)) in album.tracks.iter().enumerate() {
            track_no[*disc as usize] += 1;
            let track = track_no[*disc as usize];
            let ext = if album.flac { "flac" } else { "wav" };
            let path = dir.join(format!("{disc}-{track:02} {title}.{ext}"));
            let bytes = if album.flac { flac(*seconds) } else { wav(*seconds, 220.0 + (ai * 40 + ti * 15) as f32) };
            fs::File::create(&path)?.write_all(&bytes)?;
            let mut file = fs::OpenOptions::new().read(true).write(true).open(&path)?;
            let opts = ParseOptions::new();
            if album.flac {
                let mut f = FlacFile::read_from(&mut file, opts).map_err(std::io::Error::other)?;
                let mut v = VorbisComments::new();
                v.push("TITLE".into(), (*title).into());
                for a in *artists {
                    v.push("ARTIST".into(), (*a).into());
                }
                v.push("ALBUM".into(), album.title.into());
                v.push("ALBUMARTIST".into(), album.album_artist.into());
                v.push("DATE".into(), album.year.to_string());
                v.push("TRACKNUMBER".into(), track.to_string());
                v.push("DISCNUMBER".into(), disc.to_string());
                v.push("DISCTOTAL".into(), discs.to_string());
                v.push("GENRE".into(), album.genre.into());
                f.set_vorbis_comments(v);
                if let Some(png) = &png {
                    f.insert_picture(picture(png), None).map_err(std::io::Error::other)?;
                }
                file.seek(SeekFrom::Start(0))?;
                f.save_to(&mut file, WriteOptions::default()).map_err(std::io::Error::other)?;
            } else {
                let mut f = WavFile::read_from(&mut file, opts).map_err(std::io::Error::other)?;
                let mut t = Id3v2Tag::new();
                let text = |id: &'static str, v: String| {
                    Frame::Text(TextInformationFrame::new(FrameId::new(id).unwrap(), TextEncoding::UTF8, v))
                };
                t.insert(text("TIT2", (*title).into()));
                t.insert(text("TPE1", artists.join("\0")));
                t.insert(text("TPE2", album.album_artist.into()));
                t.insert(text("TALB", album.title.into()));
                t.insert(Frame::Timestamp(TimestampFrame::new(
                    FrameId::new("TDRC").unwrap(),
                    TextEncoding::UTF8,
                    Timestamp { year: album.year, ..Default::default() },
                )));
                t.insert(text("TRCK", format!("{track}/{}", album.tracks.len())));
                t.insert(text("TPOS", format!("{disc}/{discs}")));
                t.insert(text("TCON", album.genre.into()));
                if album.compilation {
                    t.insert(text("TCMP", "1".into()));
                }
                if let Some(png) = &png {
                    t.insert_picture(picture(png));
                }
                f.set_id3v2(t);
                file.seek(SeekFrom::Start(0))?;
                f.save_to(&mut file, WriteOptions::default()).map_err(std::io::Error::other)?;
            }
            n += 1;
        }
    }
    Ok(n)
}
