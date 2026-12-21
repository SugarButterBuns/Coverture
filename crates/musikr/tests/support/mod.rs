//! Test fixtures: minimal but valid audio containers synthesized byte by byte, then tagged with
//! lofty's own tag writers (so the tag encoding is independent of musikr's reading code).
//! Files are generated into Cargo's per-test temp directory at test time; nothing binary is
//! committed.

#![allow(dead_code)]

use std::fs;
use std::io::{Cursor, Write};
use std::path::{Path, PathBuf};

use lofty::config::{ParseOptions, WriteOptions};
use lofty::file::AudioFile;
use lofty::flac::FlacFile;
use lofty::id3::v2::{ExtendedTextFrame, Frame, FrameId, Id3v2Tag, TextInformationFrame, TimestampFrame};
use lofty::iff::wav::WavFile;
use lofty::mp4::{Atom, AtomData, AtomIdent, Ilst, Mp4File};
use lofty::mpeg::MpegFile;
use lofty::ogg::tag::VorbisComments;
use lofty::ogg::{OggPictureStorage, OpusFile, VorbisFile};
use lofty::picture::{MimeType, Picture, PictureType};
use lofty::tag::{Accessor, items::Timestamp};
use lofty::TextEncoding;

/// A fresh, empty directory under Cargo's integration-test temp dir.
pub fn temp_dir(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("musikr-tests").join(name);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// A tiny solid-colour PNG.
pub fn png(rgb: [u8; 3], size: u32) -> Vec<u8> {
    let img = image::RgbImage::from_pixel(size, size, image::Rgb(rgb));
    let mut out = Cursor::new(Vec::new());
    img.write_to(&mut out, image::ImageFormat::Png).unwrap();
    out.into_inner()
}

/// Common tags written into every fixture.
#[derive(Clone)]
pub struct Tags {
    pub title: String,
    pub artists: Vec<String>,
    pub album: String,
    pub album_artist: Option<String>,
    pub date: (u16, u8, u8),
    pub track: (u32, u32),
    pub disc: (u32, u32),
    pub genre: String,
    pub mbid: Option<String>,
    pub replay_gain_track: Option<String>,
    pub cover: Option<Vec<u8>>,
}

impl Default for Tags {
    fn default() -> Self {
        Tags {
            title: "Fixture Title".into(),
            artists: vec!["Artist One".into(), "Artist Two".into()],
            album: "Fixture Album".into(),
            album_artist: Some("Fixture Album Artist".into()),
            date: (2020, 3, 4),
            track: (2, 10),
            disc: (1, 2),
            genre: "Rock".into(),
            mbid: Some("0a1b2c3d-4e5f-4a6b-8c7d-9e0f1a2b3c4d".into()),
            replay_gain_track: Some("-6.50 dB".into()),
            cover: None,
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Containers

/// MPEG-1 Layer III, 128 kbps, 44.1 kHz: `frames` silent frames of 417 bytes.
pub fn mp3_skeleton(frames: usize) -> Vec<u8> {
    let mut out = Vec::new();
    for _ in 0..frames {
        let mut frame = vec![0u8; 417];
        frame[..4].copy_from_slice(&[0xFF, 0xFB, 0x90, 0x64]);
        out.extend_from_slice(&frame);
    }
    out
}

/// PCM WAV, mono 16-bit 8 kHz, one second of silence.
pub fn wav_skeleton() -> Vec<u8> {
    let data_len = 16000u32;
    let mut out = Vec::new();
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(4 + 8 + 16 + 8 + data_len).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&1u16.to_le_bytes()); // channels
    out.extend_from_slice(&8000u32.to_le_bytes());
    out.extend_from_slice(&16000u32.to_le_bytes()); // byte rate
    out.extend_from_slice(&2u16.to_le_bytes()); // block align
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    out.resize(out.len() + data_len as usize, 0);
    out
}

/// FLAC with only a STREAMINFO block: stereo 16-bit 44.1 kHz, 44100 samples.
pub fn flac_skeleton() -> Vec<u8> {
    let mut out = b"fLaC".to_vec();
    out.push(0x80); // last block, STREAMINFO
    out.extend_from_slice(&[0, 0, 34]);
    out.extend_from_slice(&4096u16.to_be_bytes());
    out.extend_from_slice(&4096u16.to_be_bytes());
    out.extend_from_slice(&[0, 0, 0, 0, 0, 0]); // min/max frame size unknown
    // 20 bits sample rate, 3 bits channels-1, 5 bits bps-1, 36 bits total samples
    let packed: u64 = (44100u64 << 44) | (1u64 << 41) | (15u64 << 36) | 44100u64;
    out.extend_from_slice(&packed.to_be_bytes());
    out.extend_from_slice(&[0u8; 16]); // MD5
    // A few bytes of "audio" so the stream isn't empty.
    out.extend_from_slice(&[0xFF, 0xF8, 0x69, 0x08, 0x00, 0x00]);
    out
}

fn ogg_crc(data: &[u8]) -> u32 {
    let mut crc = 0u32;
    for &b in data {
        crc ^= (b as u32) << 24;
        for _ in 0..8 {
            crc = if crc & 0x8000_0000 != 0 { (crc << 1) ^ 0x04C1_1DB7 } else { crc << 1 };
        }
    }
    crc
}

/// One Ogg page holding whole packets.
fn ogg_page(header_type: u8, granule: u64, serial: u32, seq: u32, packets: &[&[u8]]) -> Vec<u8> {
    let mut lacing = Vec::new();
    let mut body = Vec::new();
    for p in packets {
        let mut n = p.len();
        while n >= 255 {
            lacing.push(255);
            n -= 255;
        }
        lacing.push(n as u8);
        body.extend_from_slice(p);
    }
    let mut page = b"OggS".to_vec();
    page.push(0);
    page.push(header_type);
    page.extend_from_slice(&granule.to_le_bytes());
    page.extend_from_slice(&serial.to_le_bytes());
    page.extend_from_slice(&seq.to_le_bytes());
    page.extend_from_slice(&[0, 0, 0, 0]);
    page.push(lacing.len() as u8);
    page.extend_from_slice(&lacing);
    page.extend_from_slice(&body);
    let crc = ogg_crc(&page);
    page[22..26].copy_from_slice(&crc.to_le_bytes());
    page
}

fn vorbis_comment_body(vendor: &str) -> Vec<u8> {
    let mut v = (vendor.len() as u32).to_le_bytes().to_vec();
    v.extend_from_slice(vendor.as_bytes());
    v.extend_from_slice(&0u32.to_le_bytes());
    v
}

/// Ogg Opus: stereo, pre-skip 312, one second long.
pub fn opus_skeleton() -> Vec<u8> {
    let serial = 0x1234;
    let mut head = b"OpusHead".to_vec();
    head.push(1);
    head.push(2);
    head.extend_from_slice(&312u16.to_le_bytes());
    head.extend_from_slice(&48000u32.to_le_bytes());
    head.extend_from_slice(&0i16.to_le_bytes());
    head.push(0);
    let mut tags = b"OpusTags".to_vec();
    tags.extend_from_slice(&vorbis_comment_body("musikr-test"));
    let audio = [0xFCu8, 0xFF, 0xFE];
    let mut out = ogg_page(0x02, 0, serial, 0, &[&head]);
    out.extend(ogg_page(0x00, 0, serial, 1, &[&tags]));
    out.extend(ogg_page(0x04, 48000 + 312, serial, 2, &[&audio]));
    out
}

/// Ogg Vorbis: stereo 44.1 kHz, one second long (the setup header is a stub).
pub fn vorbis_skeleton() -> Vec<u8> {
    let serial = 0x5678;
    let mut ident = vec![1u8];
    ident.extend_from_slice(b"vorbis");
    ident.extend_from_slice(&0u32.to_le_bytes());
    ident.push(2);
    ident.extend_from_slice(&44100u32.to_le_bytes());
    ident.extend_from_slice(&0i32.to_le_bytes());
    ident.extend_from_slice(&128000i32.to_le_bytes());
    ident.extend_from_slice(&0i32.to_le_bytes());
    ident.push(0xB8);
    ident.push(1);
    let mut comment = vec![3u8];
    comment.extend_from_slice(b"vorbis");
    comment.extend_from_slice(&vorbis_comment_body("musikr-test"));
    comment.push(1);
    let mut setup = vec![5u8];
    setup.extend_from_slice(b"vorbis");
    setup.extend_from_slice(&[0, 0, 0, 0, 1]);
    let audio = [0u8; 8];
    let mut out = ogg_page(0x02, 0, serial, 0, &[&ident]);
    out.extend(ogg_page(0x00, 0, serial, 1, &[&comment, &setup]));
    out.extend(ogg_page(0x04, 44100, serial, 2, &[&audio]));
    out
}

fn atom(kind: &[u8; 4], payload: &[u8]) -> Vec<u8> {
    let mut v = ((payload.len() + 8) as u32).to_be_bytes().to_vec();
    v.extend_from_slice(kind);
    v.extend_from_slice(payload);
    v
}

fn full_atom(kind: &[u8; 4], payload: &[u8]) -> Vec<u8> {
    let mut p = vec![0u8; 4];
    p.extend_from_slice(payload);
    atom(kind, &p)
}

/// MP4/M4A: one AAC-LC track, stereo 44.1 kHz, one second long (no real samples).
pub fn m4a_skeleton() -> Vec<u8> {
    let ftyp = atom(b"ftyp", b"M4A \0\0\0\0M4A mp42isom");
    let mdat = atom(b"mdat", &[0u8; 16]);

    let mut mvhd = Vec::new();
    mvhd.extend_from_slice(&[0u8; 8]); // creation, modification
    mvhd.extend_from_slice(&1000u32.to_be_bytes());
    mvhd.extend_from_slice(&1000u32.to_be_bytes());
    mvhd.extend_from_slice(&0x0001_0000u32.to_be_bytes());
    mvhd.extend_from_slice(&0x0100u16.to_be_bytes());
    mvhd.extend_from_slice(&[0u8; 10]);
    for v in [0x0001_0000u32, 0, 0, 0, 0x0001_0000, 0, 0, 0, 0x4000_0000] {
        mvhd.extend_from_slice(&v.to_be_bytes());
    }
    mvhd.extend_from_slice(&[0u8; 24]);
    mvhd.extend_from_slice(&2u32.to_be_bytes());
    let mvhd = full_atom(b"mvhd", &mvhd);

    let mut tkhd = Vec::new();
    tkhd.extend_from_slice(&[0u8; 8]);
    tkhd.extend_from_slice(&1u32.to_be_bytes());
    tkhd.extend_from_slice(&[0u8; 4]);
    tkhd.extend_from_slice(&1000u32.to_be_bytes());
    tkhd.extend_from_slice(&[0u8; 8]);
    tkhd.extend_from_slice(&[0u8; 4]); // layer, alternate group
    tkhd.extend_from_slice(&0x0100u16.to_be_bytes());
    tkhd.extend_from_slice(&[0u8; 2]);
    for v in [0x0001_0000u32, 0, 0, 0, 0x0001_0000, 0, 0, 0, 0x4000_0000] {
        tkhd.extend_from_slice(&v.to_be_bytes());
    }
    tkhd.extend_from_slice(&[0u8; 8]);
    let mut tkhd = full_atom(b"tkhd", &tkhd);
    tkhd[11] = 7; // flags: enabled, in movie, in preview

    let mut mdhd = Vec::new();
    mdhd.extend_from_slice(&[0u8; 8]);
    mdhd.extend_from_slice(&44100u32.to_be_bytes());
    mdhd.extend_from_slice(&44100u32.to_be_bytes());
    mdhd.extend_from_slice(&0x55C4u16.to_be_bytes());
    mdhd.extend_from_slice(&[0u8; 2]);
    let mdhd = full_atom(b"mdhd", &mdhd);

    let mut hdlr = vec![0u8; 4];
    hdlr.extend_from_slice(b"soun");
    hdlr.extend_from_slice(&[0u8; 12]);
    hdlr.push(0);
    let hdlr = full_atom(b"hdlr", &hdlr);

    let smhd = full_atom(b"smhd", &[0u8; 4]);

    // esds: ES_Descriptor > DecoderConfigDescriptor > DecoderSpecificInfo, SLConfig
    let dsi = [0x05u8, 2, 0x12, 0x10];
    let mut dcd = vec![0x40u8, 0x15, 0, 0, 0];
    dcd.extend_from_slice(&128000u32.to_be_bytes());
    dcd.extend_from_slice(&128000u32.to_be_bytes());
    dcd.extend_from_slice(&dsi);
    let mut es = vec![0u8, 1, 0];
    es.push(0x04);
    es.push(dcd.len() as u8);
    es.extend_from_slice(&dcd);
    es.extend_from_slice(&[0x06, 1, 0x02]);
    let mut esds_payload = vec![0x03u8, es.len() as u8];
    esds_payload.extend_from_slice(&es);
    let esds = full_atom(b"esds", &esds_payload);

    let mut mp4a = vec![0u8; 6];
    mp4a.extend_from_slice(&1u16.to_be_bytes());
    mp4a.extend_from_slice(&[0u8; 8]);
    mp4a.extend_from_slice(&2u16.to_be_bytes());
    mp4a.extend_from_slice(&16u16.to_be_bytes());
    mp4a.extend_from_slice(&[0u8; 4]);
    mp4a.extend_from_slice(&(44100u32 << 16).to_be_bytes());
    mp4a.extend_from_slice(&esds);
    let mp4a = atom(b"mp4a", &mp4a);

    let mut stsd = 1u32.to_be_bytes().to_vec();
    stsd.extend_from_slice(&mp4a);
    let stsd = full_atom(b"stsd", &stsd);
    let stbl = atom(b"stbl", &stsd);
    let minf = atom(b"minf", &[smhd, stbl].concat());
    let mdia = atom(b"mdia", &[mdhd, hdlr, minf].concat());
    let trak = atom(b"trak", &[tkhd, mdia].concat());
    let moov = atom(b"moov", &[mvhd, trak].concat());
    [ftyp, mdat, moov].concat()
}

// ---------------------------------------------------------------------------------------------
// Tagging

fn picture(data: &[u8]) -> Picture {
    let mime = if data.starts_with(&[0x89, b'P', b'N', b'G']) { MimeType::Png } else { MimeType::Jpeg };
    Picture::unchecked(data.to_vec()).pic_type(PictureType::CoverFront).mime_type(mime).build()
}

fn id3v2(tags: &Tags) -> Id3v2Tag {
    let mut t = Id3v2Tag::new();
    let text = |id: &'static str, v: String| {
        Frame::Text(TextInformationFrame::new(FrameId::new(id).unwrap(), TextEncoding::UTF8, v))
    };
    t.insert(text("TIT2", tags.title.clone()));
    t.insert(text("TPE1", tags.artists.join("\0")));
    t.insert(text("TALB", tags.album.clone()));
    if let Some(aa) = &tags.album_artist {
        t.insert(text("TPE2", aa.clone()));
    }
    t.insert(Frame::Timestamp(TimestampFrame::new(
        FrameId::new("TDRC").unwrap(),
        TextEncoding::UTF8,
        Timestamp {
            year: tags.date.0,
            month: Some(tags.date.1),
            day: Some(tags.date.2),
            ..Default::default()
        },
    )));
    t.insert(text("TRCK", format!("{}/{}", tags.track.0, tags.track.1)));
    t.insert(text("TPOS", format!("{}/{}", tags.disc.0, tags.disc.1)));
    t.insert(text("TCON", tags.genre.clone()));
    if let Some(mbid) = &tags.mbid {
        t.insert(Frame::UserText(ExtendedTextFrame::new(
            TextEncoding::UTF8,
            "MusicBrainz Release Track Id",
            mbid.clone(),
        )));
    }
    if let Some(rg) = &tags.replay_gain_track {
        t.insert(Frame::UserText(ExtendedTextFrame::new(TextEncoding::UTF8, "REPLAYGAIN_TRACK_GAIN", rg.clone())));
    }
    if let Some(c) = &tags.cover {
        t.insert_picture(picture(c));
    }
    t
}

fn vorbis_comments(tags: &Tags, with_pictures: bool) -> VorbisComments {
    let mut v = VorbisComments::new();
    v.push("TITLE".into(), tags.title.clone());
    for a in &tags.artists {
        v.push("ARTIST".into(), a.clone());
    }
    v.push("ALBUM".into(), tags.album.clone());
    if let Some(aa) = &tags.album_artist {
        v.push("ALBUMARTIST".into(), aa.clone());
    }
    v.push("DATE".into(), format!("{:04}-{:02}-{:02}", tags.date.0, tags.date.1, tags.date.2));
    v.push("TRACKNUMBER".into(), tags.track.0.to_string());
    v.push("TRACKTOTAL".into(), tags.track.1.to_string());
    v.push("DISCNUMBER".into(), tags.disc.0.to_string());
    v.push("DISCTOTAL".into(), tags.disc.1.to_string());
    v.push("GENRE".into(), tags.genre.clone());
    if let Some(mbid) = &tags.mbid {
        v.push("MUSICBRAINZ_RELEASETRACKID".into(), mbid.clone());
    }
    if let Some(rg) = &tags.replay_gain_track {
        v.push("REPLAYGAIN_TRACK_GAIN".into(), rg.clone());
    }
    if with_pictures
        && let Some(c) = &tags.cover {
            v.insert_picture(picture(c), None).unwrap();
        }
    v
}

fn ilst(tags: &Tags) -> Ilst {
    let mut i = Ilst::new();
    let text = |s: &str| AtomData::UTF8(s.to_owned());
    i.insert(Atom::new(AtomIdent::Fourcc(*b"\xa9nam"), text(&tags.title)));
    i.insert(
        Atom::from_collection(AtomIdent::Fourcc(*b"\xa9ART"), tags.artists.iter().map(|a| text(a)).collect())
            .unwrap(),
    );
    i.insert(Atom::new(AtomIdent::Fourcc(*b"\xa9alb"), text(&tags.album)));
    if let Some(aa) = &tags.album_artist {
        i.insert(Atom::new(AtomIdent::Fourcc(*b"aART"), text(aa)));
    }
    i.insert(Atom::new(
        AtomIdent::Fourcc(*b"\xa9day"),
        text(&format!("{:04}-{:02}-{:02}", tags.date.0, tags.date.1, tags.date.2)),
    ));
    i.set_track(tags.track.0);
    i.set_track_total(tags.track.1);
    i.set_disk(tags.disc.0);
    i.set_disk_total(tags.disc.1);
    i.insert(Atom::new(AtomIdent::Fourcc(*b"\xa9gen"), text(&tags.genre)));
    if let Some(mbid) = &tags.mbid {
        i.insert(Atom::new(
            AtomIdent::Freeform { mean: "com.apple.iTunes".into(), name: "MusicBrainz Release Track Id".into() },
            text(mbid),
        ));
    }
    if let Some(rg) = &tags.replay_gain_track {
        i.insert(Atom::new(
            AtomIdent::Freeform { mean: "com.apple.iTunes".into(), name: "replaygain_track_gain".into() },
            text(rg),
        ));
    }
    if let Some(c) = &tags.cover {
        i.insert_picture(picture(c));
    }
    i
}

/// Supported fixture formats.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Mp3,
    Flac,
    Wav,
    Opus,
    Vorbis,
    M4a,
}

impl Kind {
    pub const ALL: [Kind; 6] = [Kind::Mp3, Kind::Flac, Kind::Wav, Kind::Opus, Kind::Vorbis, Kind::M4a];

    pub fn ext(self) -> &'static str {
        match self {
            Kind::Mp3 => "mp3",
            Kind::Flac => "flac",
            Kind::Wav => "wav",
            Kind::Opus => "opus",
            Kind::Vorbis => "ogg",
            Kind::M4a => "m4a",
        }
    }
}

/// Write an untagged skeleton of `kind` to `path`.
pub fn write_skeleton(kind: Kind, path: &Path) {
    let bytes = match kind {
        Kind::Mp3 => mp3_skeleton(40),
        Kind::Flac => flac_skeleton(),
        Kind::Wav => wav_skeleton(),
        Kind::Opus => opus_skeleton(),
        Kind::Vorbis => vorbis_skeleton(),
        Kind::M4a => m4a_skeleton(),
    };
    fs::File::create(path).unwrap().write_all(&bytes).unwrap();
}

/// Write a tagged fixture of `kind` to `path`.
pub fn write_fixture(kind: Kind, path: &Path, tags: &Tags) {
    write_skeleton(kind, path);
    let mut file = fs::OpenOptions::new().read(true).write(true).open(path).unwrap();
    let opts = ParseOptions::new();
    let w = WriteOptions::default();
    match kind {
        Kind::Mp3 => {
            let mut f = MpegFile::read_from(&mut file, opts).expect("parse mp3 skeleton");
            f.set_id3v2(id3v2(tags));
            reset(&mut file);
            f.save_to(&mut file, w).expect("write mp3");
        }
        Kind::Wav => {
            let mut f = WavFile::read_from(&mut file, opts).expect("parse wav skeleton");
            f.set_id3v2(id3v2(tags));
            reset(&mut file);
            f.save_to(&mut file, w).expect("write wav");
        }
        Kind::Flac => {
            let mut f = FlacFile::read_from(&mut file, opts).expect("parse flac skeleton");
            f.set_vorbis_comments(vorbis_comments(tags, false));
            if let Some(c) = &tags.cover {
                f.insert_picture(picture(c), None).unwrap();
            }
            reset(&mut file);
            f.save_to(&mut file, w).expect("write flac");
        }
        Kind::Opus => {
            let mut f = OpusFile::read_from(&mut file, opts).expect("parse opus skeleton");
            f.set_vorbis_comments(vorbis_comments(tags, true));
            reset(&mut file);
            f.save_to(&mut file, w).expect("write opus");
        }
        Kind::Vorbis => {
            let mut f = VorbisFile::read_from(&mut file, opts).expect("parse vorbis skeleton");
            f.set_vorbis_comments(vorbis_comments(tags, true));
            reset(&mut file);
            f.save_to(&mut file, w).expect("write vorbis");
        }
        Kind::M4a => {
            let mut f = Mp4File::read_from(&mut file, opts).expect("parse m4a skeleton");
            f.set_ilst(ilst(tags));
            reset(&mut file);
            f.save_to(&mut file, w).expect("write m4a");
        }
    }
}

fn reset(file: &mut fs::File) {
    use std::io::{Seek, SeekFrom};
    file.seek(SeekFrom::Start(0)).unwrap();
}
