//! Raw metadata extraction with the pure-Rust `lofty` crate.
//!
//! This replaces the original TagLib JNI layer (`taglib_jni.cpp`, `JMetadataBuilder.cpp`,
//! `NativeTagMap.kt`). It produces the same three flat tag maps the Kotlin tag parser consumes:
//!
//! - `id3v2`: ID3v1 fields (as `TIT2`/`TPE1`/`TALB`/`TRCK`/`TYER`/`TCON`) overlaid by ID3v2 text
//!   frames keyed by frame ID, and `TXXX` frames keyed `TXXX:<DESCRIPTION UPPERCASED>`.
//! - `xiph`: Vorbis comments with uppercased keys.
//! - `mp4`: `ilst` atoms keyed by their (case-sensitive) fourcc, freeform atoms keyed
//!   `----:<MEAN:NAME UPPERCASED>`, integer pairs (`trkn`/`disk`) as `"n/total"`.
//!
//! ID3v2 date frames (`TDRC`, `TDOR`, `TDRL`, ...) are the raw frame text as TagLib gave it, not
//! lofty's parsed timestamps (see [`raw_id3v2`]).
//!
//! Every value is trimmed and blank values are dropped, as `NativeTagMap` did. Supported
//! formats are exactly those the original dispatched: MPEG audio, FLAC, Ogg Opus, Ogg Vorbis,
//! WAV and MP4/M4A. (APE tags were never read: the original built TagLib with `WITH_APE=OFF`.)

use std::collections::HashMap;
use std::io::{self, Read, Seek, SeekFrom};

use lofty::config::{ParseOptions, ParsingMode};
use lofty::file::{AudioFile, FileType};
use lofty::flac::FlacFile;
use lofty::id3::v1::Id3v1Tag;
use lofty::id3::v2::{Frame, Id3v2Tag, Id3v2Version};
use lofty::iff::wav::WavFile;
use lofty::mp4::{AtomData, AtomIdent, Mp4Codec, Mp4File};
use lofty::mpeg::MpegFile;
use lofty::ogg::tag::VorbisComments;
use lofty::ogg::{OggPictureStorage, OpusFile, VorbisFile};
use lofty::picture::{Picture, PictureInformation, PictureType};
use lofty::probe::Probe;

use crate::util::{correct_whitespace_list, kotlin_uppercase};

mod raw_id3v2;

use raw_id3v2::DateFrames;

/// A flat tag map: key → non-empty list of trimmed, non-blank values.
pub type TagMap = HashMap<String, Vec<String>>;

/// Audio properties of a file (`Properties.kt`).
#[derive(Clone, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[derive(Default)]
pub struct Properties {
    /// The detected MIME type: `audio/mpeg`, `audio/flac`, `audio/opus`, `audio/vorbis`,
    /// `audio/wav`, `audio/aac`, `audio/alac` or `audio/mp4`.
    pub mime_type: String,
    /// Duration in milliseconds.
    pub duration_ms: i64,
    /// Average bitrate in kbps.
    pub bitrate_kbps: i32,
    /// Sample rate in Hz.
    pub sample_rate_hz: i32,
}

/// Everything extracted from one audio file.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Metadata {
    /// ID3v1/ID3v2 values (see module docs).
    pub id3v2: TagMap,
    /// Vorbis comment values.
    pub xiph: TagMap,
    /// MP4 `ilst` values.
    pub mp4: TagMap,
    /// The embedded cover image bytes (front cover preferred), if any.
    pub cover: Option<Vec<u8>>,
    /// Audio properties.
    pub properties: Properties,
}


/// The outcome of extracting metadata from a file (`MetadataResult`).
#[derive(Debug)]
pub enum MetadataResult {
    /// The file was parsed.
    Success(Metadata),
    /// The file is audio but has no usable audio properties.
    NoMetadata,
    /// The file is not a supported audio file (or is corrupt).
    NotAudio,
    /// The file could not be read.
    ProviderFailed(std::io::Error),
}

fn parse_options(mode: ParsingMode) -> ParseOptions {
    ParseOptions::new()
        .parsing_mode(mode)
        .read_properties(true)
        .read_cover_art(true)
        .implicit_conversions(true)
}

/// Extract metadata from an open file. `name` (the file name) is used as a fallback type hint
/// when content sniffing fails, like TagLib's extension-based `FileRef`.
pub fn extract<R: Read + Seek>(reader: R, name: Option<&str>) -> MetadataResult {
    let mut reader = Tracked { inner: reader, error: None };
    if let Err(e) = reader.seek(SeekFrom::Start(0)) {
        return MetadataResult::ProviderFailed(e);
    }
    let probe = match Probe::new(&mut reader).guess_file_type() {
        Ok(p) => p,
        Err(e) => return MetadataResult::ProviderFailed(e),
    };
    let file_type = probe.file_type().or_else(|| {
        name.and_then(|n| n.rsplit_once('.')).and_then(|(_, ext)| FileType::from_ext(ext))
    });
    let Some(file_type) = file_type else { return MetadataResult::NotAudio };
    if let Err(e) = reader.seek(SeekFrom::Start(0)) {
        return MetadataResult::ProviderFailed(e);
    }
    match extract_typed(&mut reader, file_type) {
        Ok(Some(m)) => MetadataResult::Success(m),
        Ok(None) => MetadataResult::NotAudio,
        Err(()) => match reader.error.take() {
            // The underlying reader failed: the provider is at fault, not the file.
            Some(e) => MetadataResult::ProviderFailed(e),
            // lofty rejected the data itself (including truncated/garbled streams, which it
            // reports as I/O errors). TagLib reported such files as invalid, which the original
            // surfaced as NotAudio.
            None => MetadataResult::NotAudio,
        },
    }
}

/// Records the first error returned by the underlying reader, so that reader failures can be
/// told apart from malformed data.
struct Tracked<R> {
    inner: R,
    error: Option<std::io::Error>,
}

impl<R> Tracked<R> {
    fn track<T>(&mut self, r: std::io::Result<T>) -> std::io::Result<T> {
        r.inspect_err(|e| {
            if self.error.is_none() {
                self.error = Some(std::io::Error::new(e.kind(), e.to_string()));
            }
        })
    }
}

impl<R: Read> Read for Tracked<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let r = self.inner.read(buf);
        self.track(r)
    }
}

impl<R: Seek> Seek for Tracked<R> {
    fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
        let r = self.inner.seek(pos);
        // Seeking before the start is lofty probing bad offsets, not a provider failure.
        if r.as_ref().is_err_and(|e| e.kind() == std::io::ErrorKind::InvalidInput) {
            return r;
        }
        self.track(r)
    }
}

fn ms(d: std::time::Duration) -> i64 {
    d.as_millis() as i64
}

/// Read a file with lofty, first in [`ParsingMode::BestAttempt`], then (if that fails) again in
/// [`ParsingMode::Relaxed`]. TagLib was lenient: a malformed frame (say, a date lofty cannot
/// parse as a timestamp) never made it reject a file, but in `BestAttempt` such a frame fails
/// the whole tag and so the whole file.
fn read_lenient<R: Read + Seek, F>(
    reader: &mut R,
    read: impl Fn(&mut R, ParseOptions) -> Result<F, lofty::error::FileParseError>,
) -> Result<F, ()> {
    match read(reader, parse_options(ParsingMode::BestAttempt)) {
        Ok(f) => Ok(f),
        Err(_) => {
            reader.seek(SeekFrom::Start(0)).map_err(|_| ())?;
            read(reader, parse_options(ParsingMode::Relaxed)).map_err(file_err)
        }
    }
}

/// The raw ID3v2 date frames of the file (see [`raw_id3v2`]). Only an I/O failure is an error.
fn raw_dates<R: Read + Seek>(reader: &mut R, file_type: FileType) -> Result<Option<DateFrames>, ()> {
    raw_id3v2::read_date_frames(reader, file_type).map_err(|_| ())
}

/// Read a trailing ID3v1 tag where TagLib's `Utils::findID3v1` looks for it (a `TAG` 128 bytes
/// from the end that is not part of an `APETAGEX` footer).
fn read_id3v1<R: Read + Seek>(reader: &mut R) -> io::Result<Option<Id3v1Tag>> {
    let len = reader.seek(SeekFrom::End(0))?;
    if len >= 131 {
        reader.seek(SeekFrom::End(-131))?;
        let mut probe = [0u8; 8];
        reader.read_exact(&mut probe)?;
        if &probe[3..6] != b"TAG" || &probe == b"APETAGEX" {
            return Ok(None);
        }
    } else if len < 128 {
        return Ok(None);
    }
    reader.seek(SeekFrom::End(-128))?;
    let mut block = [0u8; 128];
    reader.read_exact(&mut block)?;
    Ok(parse_id3v1(&block))
}

/// lofty's ID3v1 decoding (`id3/v1/read.rs` in `BestAttempt` mode), so that FLAC and MPEG
/// files (whose ID3v1 tag lofty decodes itself) agree.
fn parse_id3v1(block: &[u8; 128]) -> Option<Id3v1Tag> {
    if &block[..3] != b"TAG" {
        return None;
    }
    let b = &block[3..];
    fn text(data: &[u8]) -> Option<String> {
        let end = data.iter().position(|&c| c == 0).unwrap_or(data.len());
        (end > 0).then(|| data[..end].iter().map(|&c| c as char).collect())
    }
    let mut tag = Id3v1Tag::new();
    tag.title = text(&b[..30]);
    tag.artist = text(&b[30..60]);
    tag.album = text(&b[60..90]);
    if b[90..94].iter().all(u8::is_ascii_digit) {
        tag.year = Some(b[90..94].iter().fold(0u16, |a, &c| a * 10 + u16::from(c - b'0')));
    }
    let comment_range = if b[122] == 0 && b[123] != 0 {
        tag.track_number = Some(b[123]);
        94..123
    } else {
        94..124
    };
    tag.comment = text(&b[comment_range]);
    if usize::from(b[124]) < lofty::id3::v1::GENRES.len() {
        tag.genre = Some(b[124]);
    }
    Some(tag)
}

fn extract_typed<R: Read + Seek>(
    reader: &mut R,
    file_type: FileType,
) -> Result<Option<Metadata>, ()> {
    let mut b = Builder::default();
    let properties = match file_type {
        FileType::Mpeg => {
            let f = read_lenient(reader, |r, o| MpegFile::read_from(r, o))?;
            if let Some(t) = f.id3v1() {
                b.set_id3v1(t);
            }
            if let Some(t) = f.id3v2() {
                b.set_id3v2(t, raw_dates(reader, file_type)?.as_ref());
            }
            let p = f.properties();
            Properties {
                mime_type: "audio/mpeg".into(),
                duration_ms: ms(p.duration()),
                bitrate_kbps: p.audio_bitrate() as i32,
                sample_rate_hz: p.sample_rate() as i32,
            }
        }
        FileType::Flac => {
            let f = read_lenient(reader, |r, o| FlacFile::read_from(r, o))?;
            // As the original's `parseFlac`: ID3v1, overlaid by ID3v2, plus the Xiph comment
            // (a separate map). lofty does not read ID3v1 tags in FLAC files.
            if let Some(t) = read_id3v1(reader).map_err(|_| ())? {
                b.set_id3v1(&t);
            }
            if let Some(t) = f.id3v2() {
                b.set_id3v2(t, raw_dates(reader, file_type)?.as_ref());
            }
            if let Some(t) = f.vorbis_comments() {
                b.set_xiph(t);
            }
            b.set_pictures(f.pictures());
            let p = f.properties();
            Properties {
                mime_type: "audio/flac".into(),
                duration_ms: ms(p.duration()),
                bitrate_kbps: p.audio_bitrate() as i32,
                sample_rate_hz: p.sample_rate() as i32,
            }
        }
        FileType::Opus => {
            let f = read_lenient(reader, |r, o| OpusFile::read_from(r, o))?;
            b.set_xiph(f.vorbis_comments());
            let p = f.properties();
            Properties {
                mime_type: "audio/opus".into(),
                duration_ms: ms(p.duration()),
                bitrate_kbps: p.audio_bitrate() as i32,
                // TagLib reports Opus' fixed decode rate.
                sample_rate_hz: 48000,
            }
        }
        FileType::Vorbis => {
            let f = read_lenient(reader, |r, o| VorbisFile::read_from(r, o))?;
            b.set_xiph(f.vorbis_comments());
            let p = f.properties();
            Properties {
                mime_type: "audio/vorbis".into(),
                duration_ms: ms(p.duration()),
                bitrate_kbps: p.audio_bitrate() as i32,
                sample_rate_hz: p.sample_rate() as i32,
            }
        }
        FileType::Wav => {
            let f = read_lenient(reader, |r, o| WavFile::read_from(r, o))?;
            if let Some(t) = f.id3v2() {
                b.set_id3v2(t, raw_dates(reader, file_type)?.as_ref());
            }
            let p = f.properties();
            Properties {
                mime_type: "audio/wav".into(),
                duration_ms: ms(p.duration()),
                bitrate_kbps: p.bitrate() as i32,
                sample_rate_hz: p.sample_rate() as i32,
            }
        }
        FileType::Mp4 => {
            let f = read_lenient(reader, |r, o| Mp4File::read_from(r, o))?;
            let p = f.properties();
            let mime = match p.codec() {
                Some(Mp4Codec::AAC) => "audio/aac",
                Some(Mp4Codec::ALAC) => "audio/alac",
                _ => "audio/mp4",
            };
            if let Some(ilst) = f.ilst() {
                b.set_mp4(ilst);
            }
            Properties {
                mime_type: mime.into(),
                duration_ms: ms(p.duration()),
                bitrate_kbps: p.audio_bitrate().unwrap_or(0) as i32,
                sample_rate_hz: p.sample_rate().unwrap_or(0) as i32,
            }
        }
        // Formats TagLib could open but the original never dispatched are "not audio".
        _ => return Ok(None),
    };
    Ok(Some(Metadata {
        id3v2: b.id3v2,
        xiph: b.xiph,
        mp4: b.mp4,
        cover: b.cover,
        properties,
    }))
}

fn file_err(_: lofty::error::FileParseError) {}

#[derive(Default)]
struct Builder {
    id3v2: TagMap,
    xiph: TagMap,
    mp4: TagMap,
    cover: Option<Vec<u8>>,
}

fn add(map: &mut TagMap, key: String, values: &[impl AsRef<str>]) {
    let corrected = correct_whitespace_list(values);
    if !corrected.is_empty() {
        map.insert(key, corrected);
    }
}

/// ID3v2.4 separates multiple values with NUL; TagLib's `fieldList()` splits on it.
fn split_nul(s: &str) -> Vec<&str> {
    s.split('\0').collect()
}

impl Builder {
    fn set_id3v1(&mut self, tag: &Id3v1Tag) {
        let m = &mut self.id3v2;
        add(m, "TIT2".into(), &[tag.title.as_deref().unwrap_or("")]);
        add(m, "TPE1".into(), &[tag.artist.as_deref().unwrap_or("")]);
        add(m, "TALB".into(), &[tag.album.as_deref().unwrap_or("")]);
        add(m, "TRCK".into(), &[tag.track_number.unwrap_or(0).to_string()]);
        add(m, "TYER".into(), &[tag.year.unwrap_or(0).to_string()]);
        if let Some(g) = tag.genre
            && g != 255 {
                add(m, "TCON".into(), &[g.to_string()]);
            }
    }

    /// `raw_dates`: the tag's date frames as TagLib read them; they replace lofty's timestamp
    /// frames. `None` if the tag could not be located for raw reading (lofty's values are
    /// used then).
    fn set_id3v2(&mut self, tag: &Id3v2Tag, raw_dates: Option<&DateFrames>) {
        let mut first_pic: Option<&Picture> = None;
        let mut front_pic: Option<&Picture> = None;
        let v3 = tag.original_version() == Id3v2Version::V3;
        for frame in tag {
            match frame {
                // TagLib keeps these ID3v2.3 frames only as unknown (non-text) frames, so the
                // original never saw them (`TDAT`/`TIME` are folded into `TDRC` instead).
                Frame::Text(_) if v3 && matches!(frame.id_str(), "TDAT" | "TIME" | "TRDA" | "TSIZ") => {}
                Frame::Timestamp(_) if raw_dates.is_some() => {}
                Frame::UserText(f) => {
                    let values = split_nul(&f.content);
                    add(
                        &mut self.id3v2,
                        format!("TXXX:{}", kotlin_uppercase(&f.description)),
                        &values,
                    );
                }
                Frame::Text(f) => {
                    add(&mut self.id3v2, frame.id_str().to_owned(), &split_nul(&f.value));
                }
                Frame::Timestamp(f) => {
                    // Fallback only: lofty's re-formatted timestamp (ISO-8601).
                    add(&mut self.id3v2, frame.id_str().to_owned(), &[f.timestamp.to_string()]);
                }
                Frame::Picture(f) => {
                    let pic: &Picture = &f.picture;
                    if first_pic.is_none() {
                        first_pic = Some(pic);
                    }
                    if front_pic.is_none() && pic.pic_type() == PictureType::CoverFront {
                        front_pic = Some(pic);
                    }
                }
                _ => {}
            }
        }
        if let Some(p) = front_pic.or(first_pic) {
            self.cover = Some(p.data().to_vec());
        }
        for (id, values) in raw_dates.into_iter().flatten() {
            add(&mut self.id3v2, (*id).to_owned(), values);
        }
    }

    fn set_xiph(&mut self, tag: &VorbisComments) {
        let mut grouped: indexmap::IndexMap<String, Vec<&str>> = indexmap::IndexMap::new();
        for (k, v) in tag.items() {
            grouped.entry(kotlin_uppercase(k)).or_default().push(v);
        }
        for (k, v) in grouped {
            add(&mut self.xiph, k, &v);
        }
        self.set_pictures(tag.pictures());
    }

    fn set_pictures(&mut self, pics: &[(Picture, PictureInformation)]) {
        if let Some((p, _)) = pics.iter().find(|(p, _)| p.pic_type() == PictureType::CoverFront) {
            self.cover = Some(p.data().to_vec());
        } else if let Some((p, _)) = pics.first() {
            self.cover = Some(p.data().to_vec());
        }
    }

    fn set_mp4(&mut self, ilst: &lofty::mp4::Ilst) {
        for atom in ilst {
            let key = match atom.ident() {
                AtomIdent::Fourcc(cc) => {
                    if cc == b"covr" {
                        if self.cover.is_none()
                            && let Some(AtomData::Picture(p)) =
                                atom.data().find(|d| matches!(d, AtomData::Picture(_)))
                            {
                                self.cover = Some(p.data().to_vec());
                            }
                        continue;
                    }
                    // TagLib exposes atom names as Latin-1 strings ("\u{a9}nam").
                    cc.iter().map(|&b| b as char).collect::<String>()
                }
                AtomIdent::Freeform { mean, name } => {
                    // Freeform atoms: TagLib only reads text data.
                    let values: Vec<&str> = atom
                        .data()
                        .filter_map(|d| match d {
                            AtomData::UTF8(s) | AtomData::UTF16(s) => Some(s.as_str()),
                            _ => None,
                        })
                        .collect();
                    add(
                        &mut self.mp4,
                        format!("----:{}", kotlin_uppercase(&format!("{mean}:{name}"))),
                        &values,
                    );
                    continue;
                }
            };
            let mut values: Vec<String> = Vec::new();
            for d in atom.data() {
                match d {
                    AtomData::UTF8(s) | AtomData::UTF16(s) => values.push(s.clone()),
                    AtomData::SignedInteger(i) => values.push(i.to_string()),
                    AtomData::UnsignedInteger(u) => values.push(u.to_string()),
                    AtomData::Unknown { data, .. } => {
                        if (key == "trkn" || key == "disk") && data.len() >= 6 {
                            let n = i16::from_be_bytes([data[2], data[3]]);
                            let t = i16::from_be_bytes([data[4], data[5]]);
                            values.push(format!("{n}/{t}"));
                        } else if key == "plID" && data.len() == 8 {
                            values.push(i64::from_be_bytes(data[..8].try_into().unwrap()).to_string());
                        }
                    }
                    // Booleans (cpil, pgap, ...) and pictures are not exposed, as in TagLib.
                    _ => {}
                }
            }
            add(&mut self.mp4, key, &values);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::raw_id3v2::tests::{latin1, tag};
    use super::*;
    use crate::tag::Date;
    use std::io::Cursor;

    /// MPEG-1 Layer III, 128 kbps, 44.1 kHz: silent frames of 417 bytes.
    fn mp3_frames(n: usize) -> Vec<u8> {
        let mut out = Vec::new();
        for _ in 0..n {
            let mut frame = vec![0u8; 417];
            frame[..4].copy_from_slice(&[0xFF, 0xFB, 0x90, 0x64]);
            out.extend_from_slice(&frame);
        }
        out
    }

    /// FLAC with only a STREAMINFO block (stereo 16-bit 44.1 kHz, one second).
    fn flac_stream() -> Vec<u8> {
        let mut out = b"fLaC".to_vec();
        out.push(0x80);
        out.extend_from_slice(&[0, 0, 34]);
        out.extend_from_slice(&4096u16.to_be_bytes());
        out.extend_from_slice(&4096u16.to_be_bytes());
        out.extend_from_slice(&[0; 6]);
        let packed: u64 = (44100u64 << 44) | (1u64 << 41) | (15u64 << 36) | 44100u64;
        out.extend_from_slice(&packed.to_be_bytes());
        out.extend_from_slice(&[0u8; 16]);
        out.extend_from_slice(&[0xFF, 0xF8, 0x69, 0x08, 0x00, 0x00]);
        out
    }

    fn id3v1(title: &str, year: &str) -> Vec<u8> {
        let mut t = vec![0u8; 128];
        t[..3].copy_from_slice(b"TAG");
        t[3..3 + title.len()].copy_from_slice(title.as_bytes());
        t[93..97].copy_from_slice(year.as_bytes());
        t[127] = 255;
        t
    }

    fn extract_bytes(bytes: Vec<u8>, name: &str) -> Metadata {
        match extract(Cursor::new(bytes), Some(name)) {
            MetadataResult::Success(m) => m,
            other => panic!("{name}: {other:?}"),
        }
    }

    fn mp3(major: u8, frames: &[(&str, Vec<u8>)]) -> Metadata {
        let mut bytes = tag(major, frames);
        bytes.extend(mp3_frames(20));
        extract_bytes(bytes, "a.mp3")
    }

    #[test]
    fn id3v2_dates_are_the_raw_frame_text() {
        // lofty would re-format the first two ("2016-08-16", "2016-08") and drop the third;
        // TagLib hands the text over as is, and `Date::parse` decides.
        for s in ["2016-08-16 12:00:00", "2016-8-5", "199"] {
            let m = mp3(4, &[("TIT2", latin1("Song")), ("TDRC", latin1(s)), ("TDOR", latin1(s))]);
            assert_eq!(m.id3v2["TDRC"], [s]);
            assert_eq!(m.id3v2["TDOR"], [s]);
            assert_eq!(m.id3v2["TIT2"], ["Song"]);
            assert_eq!(crate::tag::fields::date(&m), Date::parse(s));
        }
    }

    #[test]
    fn unparsable_timestamps_do_not_reject_the_file() {
        // lofty's BestAttempt mode fails the whole tag (and file) on this frame.
        let m = mp3(4, &[("TIT2", latin1("Song")), ("TDRC", latin1("Unknown"))]);
        assert_eq!(m.id3v2["TDRC"], ["Unknown"]);
        assert_eq!(m.id3v2["TIT2"], ["Song"]);
        assert_eq!(m.properties.mime_type, "audio/mpeg");
    }

    #[test]
    fn id3v23_dates_follow_taglib() {
        let m = mp3(3, &[("TYER", latin1("2019")), ("TDAT", latin1("2305")), ("TIME", latin1("2145"))]);
        assert_eq!(m.id3v2["TDRC"], ["2019-05-23T21:45"]);
        assert!(!m.id3v2.contains_key("TDAT") && !m.id3v2.contains_key("TIME"));
        // Not aggregated: TagLib still never exposes TDAT/TIME, and TYER is kept as TDRC text.
        let m = mp3(3, &[("TYER", latin1("2016-8-5")), ("TDAT", latin1("2305")), ("TORY", latin1("199"))]);
        assert_eq!(m.id3v2["TDRC"], ["2016-8-5"]);
        assert_eq!(m.id3v2["TDOR"], ["199"]);
        assert!(!m.id3v2.contains_key("TDAT") && !m.id3v2.contains_key("TYER"));
    }

    #[test]
    fn flac_reads_id3v1_then_id3v2_then_xiph() {
        // ID3v1 only.
        let mut bytes = flac_stream();
        bytes.extend(id3v1("V1 Title", "1999"));
        let m = extract_bytes(bytes, "a.flac");
        assert_eq!(m.id3v2["TIT2"], ["V1 Title"]);
        assert_eq!(m.id3v2["TYER"], ["1999"]);
        assert_eq!(crate::tag::fields::date(&m), Date::parse("1999"));

        // ID3v2 overlays ID3v1.
        let mut bytes = tag(4, &[("TIT2", latin1("V2 Title"))]);
        bytes.extend(flac_stream());
        bytes.extend(id3v1("V1 Title", "1999"));
        let m = extract_bytes(bytes, "a.flac");
        assert_eq!(m.id3v2["TIT2"], ["V2 Title"]);
        assert_eq!(m.id3v2["TYER"], ["1999"]);
    }

    #[test]
    fn id3v1_decoding_matches_lofty() {
        let mut block = [0u8; 128];
        block[..3].copy_from_slice(b"TAG");
        block[3..6].copy_from_slice(b"abc");
        block[93..97].copy_from_slice(b"19x9");
        block[125] = 0;
        block[126] = 7;
        block[127] = 17;
        let t = parse_id3v1(&block).unwrap();
        assert_eq!(t.title.as_deref(), Some("abc"));
        assert_eq!(t.artist, None);
        assert_eq!(t.year, None);
        assert_eq!(t.track_number, Some(7));
        assert_eq!(t.genre, Some(17));
        let lofty = Id3v1Tag::parse(block, ParsingMode::BestAttempt).unwrap();
        assert_eq!((t.title, t.artist, t.album, t.year, t.comment, t.track_number, t.genre),
            (lofty.title, lofty.artist, lofty.album, lofty.year, lofty.comment, lofty.track_number, lofty.genre));
    }
}
