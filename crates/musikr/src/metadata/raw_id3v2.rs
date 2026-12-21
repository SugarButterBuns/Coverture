//! The raw text of ID3v2 date frames, read the way TagLib 2 (which the original used through
//! JNI) reads them.
//!
//! lofty parses `TDRC`/`TDOR`/`TDRL`/`TDEN`/`TDTG` into structured timestamps and, for ID3v2.3,
//! rebuilds `TDRC` from `TYER`/`TDAT`/`TIME` with its own rules. Text it cannot parse is
//! dropped (or, in [`lofty::config::ParsingMode::BestAttempt`], fails the whole tag), and what
//! it can parse comes back re-formatted. The original handed TagLib's *text* to Kotlin's
//! `Date.from()`, and that date ends up in song UIDs, so musikr must hand the same text to the
//! same parser: this module re-reads the tag bytes and reproduces TagLib's behaviour for the
//! date frames only (everything else still comes from lofty).
//!
//! What TagLib 2 does, and what is mirrored here (`id3v2tag.cpp`, `id3v2framefactory.cpp`,
//! `id3v2frame.cpp`, `textidentificationframe.cpp`):
//!
//! - ID3v2.2: `TYE`/`TRD` become `TDRC`, `TOR` becomes `TDOR`, `TDR` becomes `TDRL`; `TDA`/`TIM`
//!   are discarded.
//! - ID3v2.3: `TYER` becomes `TDRC`, `TORY` becomes `TDOR`; `TDAT`/`TIME` are kept only as unknown
//!   frames. If there is exactly one `TDRC` holding exactly one 4-character value and exactly
//!   one `TDAT` whose text is 4 characters (`DDMM`), the `TDRC` text becomes `YYYY-MM-DD`, then
//!   `YYYY-MM-DDTHH:MM` if there is also exactly one 4-character `TIME` (`HHMM`). No digit
//!   checks.
//! - ID3v2.4: `TRDC` becomes `TDRC`.
//! - A text frame's values are its NUL-separated strings (empty ones dropped), decoded per the
//!   frame's encoding byte. Compressed (no zlib in the original build) and encrypted frames are
//!   unknown frames. Frame parsing stops at padding or at the first invalid frame header.

use std::io::{self, Read, Seek, SeekFrom};

use lofty::file::FileType;

/// The date frames of one tag (after TagLib's ID upgrades), in tag order: frame ID and text
/// values. A later frame with the same ID wins when building the tag map, as in the original.
pub(super) type DateFrames = Vec<(&'static str, Vec<String>)>;

/// The frame IDs lofty parses as timestamps; these are the ones read from here instead.
const DATE_IDS: [&str; 5] = ["TDRC", "TDOR", "TDRL", "TDEN", "TDTG"];

/// Locate the ID3v2 tag TagLib would read for a file of `file_type` and return its date
/// frames. `Ok(None)` if there is no tag where TagLib looks (or it is unusable); the caller then
/// keeps lofty's values.
pub(super) fn read_date_frames<R: Read + Seek>(reader: &mut R, file_type: FileType) -> io::Result<Option<DateFrames>> {
    let Some(start) = locate(reader, file_type)? else { return Ok(None) };
    reader.seek(SeekFrom::Start(start))?;
    let mut header = [0u8; 10];
    if reader.read_exact(&mut header).is_err() || &header[..3] != b"ID3" {
        return Ok(None);
    }
    let Some(header) = TagHeader::parse(&header) else { return Ok(None) };
    // Bounded by the (synchsafe, < 256 MiB) size and by the file length.
    let mut body = Vec::new();
    reader.by_ref().take(u64::from(header.size)).read_to_end(&mut body)?;
    Ok(Some(date_frames(&header, &body)))
}

/// Where TagLib looks for the tag: MPEG at the start (TagLib also scans past junk up to the
/// first MPEG frame; leading NUL padding is handled here, other cases fall back to lofty),
/// FLAC at the start only, WAV in the first `ID3 `/`id3 ` RIFF chunk.
fn locate<R: Read + Seek>(reader: &mut R, file_type: FileType) -> io::Result<Option<u64>> {
    match file_type {
        FileType::Mpeg => {
            reader.seek(SeekFrom::Start(0))?;
            let mut buf = [0u8; 4096];
            let mut offset = 0u64;
            // Skip at most 64 KiB of NUL padding.
            while offset < 64 * 1024 {
                let n = reader.read(&mut buf)?;
                if n == 0 {
                    return Ok(None);
                }
                if let Some(i) = buf[..n].iter().position(|&b| b != 0) {
                    return Ok(Some(offset + i as u64));
                }
                offset += n as u64;
            }
            Ok(None)
        }
        FileType::Flac => Ok(Some(0)),
        FileType::Wav => {
            reader.seek(SeekFrom::Start(0))?;
            let mut riff = [0u8; 12];
            if reader.read_exact(&mut riff).is_err() || &riff[..4] != b"RIFF" || &riff[8..] != b"WAVE" {
                return Ok(None);
            }
            let mut pos = 12u64;
            let end = reader.seek(SeekFrom::End(0))?;
            while pos + 8 <= end {
                reader.seek(SeekFrom::Start(pos))?;
                let mut chunk = [0u8; 8];
                reader.read_exact(&mut chunk)?;
                if &chunk[..4] == b"ID3 " || &chunk[..4] == b"id3 " {
                    return Ok(Some(pos + 8));
                }
                let size = u64::from(u32::from_le_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]));
                // Chunks are word-aligned.
                pos += 8 + size + (size & 1);
            }
            Ok(None)
        }
        _ => Ok(None),
    }
}

struct TagHeader {
    major: u8,
    unsynchronisation: bool,
    extended_header: bool,
    footer: bool,
    /// The tag size, excluding the header and footer.
    size: u32,
}

impl TagHeader {
    fn parse(h: &[u8; 10]) -> Option<Self> {
        let major = h[3];
        if !(2..=4).contains(&major) || h[6..10].iter().any(|&b| b >= 0x80) {
            return None;
        }
        Some(TagHeader {
            major,
            unsynchronisation: h[5] & 0x80 != 0,
            extended_header: h[5] & 0x40 != 0,
            footer: h[5] & 0x10 != 0,
            size: synchsafe(&h[6..10]),
        })
    }
}

/// TagLib's `SynchData::toUInt`: a synchsafe integer, or a plain big-endian one if a byte has
/// its high bit set (buggy writers).
fn synchsafe(b: &[u8]) -> u32 {
    if b.iter().any(|&x| x & 0x80 != 0) {
        return b.iter().fold(0u32, |a, &x| (a << 8) | u32::from(x));
    }
    b.iter().fold(0u32, |a, &x| (a << 7) | u32::from(x & 0x7F))
}

/// TagLib's `SynchData::decode`: drop every `0x00` that follows an `0xFF`.
fn unsynchronise(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len());
    let mut prev_ff = false;
    for &b in data {
        if !(prev_ff && b == 0) {
            out.push(b);
        }
        prev_ff = b == 0xFF;
    }
    out
}

fn be(b: &[u8]) -> u32 {
    b.iter().fold(0u32, |a, &x| (a << 8) | u32::from(x))
}

fn is_valid_id(id: &[u8]) -> bool {
    id.iter().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
}

/// Whether a valid v2.3/v2.4 frame ID follows a frame of `size` bytes starting `frame`.
fn valid_id_after(frame: &[u8], size: usize) -> bool {
    size.checked_add(10)
        .and_then(|start| frame.get(start..start.checked_add(4)?))
        .is_some_and(is_valid_id)
}

/// One parsed frame: its (upgraded) ID, whether TagLib keeps it as a text frame (vs. an
/// unknown frame), and its field data.
struct RawFrame {
    id: Vec<u8>,
    text: bool,
    data: Vec<u8>,
}

/// Frame IDs TagLib's `updateFrame` discards (keeps as unknown frames) per tag version.
fn discarded(major: u8, id: &[u8]) -> bool {
    match major {
        2 => matches!(id, b"CRM" | b"EQU" | b"LNK" | b"RVA" | b"TIM" | b"TSI" | b"TDA"),
        3 => matches!(id, b"EQUA" | b"RVAD" | b"TIME" | b"TRDA" | b"TSIZ" | b"TDAT"),
        _ => false,
    }
}

/// TagLib's `updateFrame` ID conversions, restricted to the IDs that become date frames.
fn upgrade_id(major: u8, id: &[u8]) -> Vec<u8> {
    let upgraded: Option<&[u8]> = match (major, id) {
        (2, b"TYE" | b"TRD") => Some(b"TDRC"),
        (2, b"TOR") => Some(b"TDOR"),
        (2, b"TDR") => Some(b"TDRL"),
        (3, b"TYER") => Some(b"TDRC"),
        (3, b"TORY") => Some(b"TDOR"),
        (4, b"TRDC") => Some(b"TDRC"),
        _ => None,
    };
    upgraded.unwrap_or(id).to_vec()
}

/// Parse every frame of a tag body (TagLib's `Tag::parse` + `FrameFactory::createFrame`).
fn frames(header: &TagHeader, body: &[u8]) -> Vec<RawFrame> {
    let major = header.major;
    let data = if header.unsynchronisation && major <= 3 { unsynchronise(body) } else { body.to_vec() };
    let mut pos = 0usize;
    let mut len = data.len();
    if header.extended_header && data.len() >= 4 {
        let ext = synchsafe(&data[..4]) as usize;
        if ext <= data.len() {
            pos += ext;
        }
    }
    if header.footer && len >= 10 {
        len -= 10;
    }
    let header_size = if major < 3 { 6 } else { 10 };
    let mut out = Vec::new();
    while pos + header_size < len {
        if data[pos] == 0 {
            break; // padding
        }
        let frame = &data[pos..];
        let (mut id, size, flags) = if major < 3 {
            (frame[..3].to_vec(), be(&frame[3..6]) as usize, [0u8, 0u8])
        } else if major == 3 {
            (frame[..4].to_vec(), be(&frame[4..8]) as usize, [frame[8], frame[9]])
        } else {
            let mut size = synchsafe(&frame[4..8]) as usize;
            // TagLib's iTunes hack: v2.4 frames written with v2.3 (non-synchsafe) sizes.
            if size > 127 && !valid_id_after(frame, size) {
                let plain = be(&frame[4..8]) as usize;
                if valid_id_after(frame, plain) {
                    size = plain;
                }
            }
            (frame[..4].to_vec(), size, [frame[8], frame[9]])
        };
        let (compression, encryption, unsync, data_length_indicator) = match major {
            3 => (flags[1] & 0x80 != 0, flags[1] & 0x40 != 0, false, false),
            4 => (flags[1] & 0x08 != 0, flags[1] & 0x04 != 0, flags[1] & 0x02 != 0, flags[1] & 0x01 != 0),
            _ => (false, false, false, false),
        };
        let min = if data_length_indicator { 4 } else { 0 };
        if size <= min || size > frame.len() {
            break;
        }
        let mut frame_major = major;
        // TagLib's iTunes hack: v2.3 tags holding v2.2 frame IDs ("TYE\0").
        if major == 3 && id[3] == 0 {
            id.truncate(3);
            frame_major = 2;
        }
        if !is_valid_id(&id) {
            break;
        }
        // The frame body (after the header), un-synchronised for v2.4.
        let end = (header_size + size).min(frame.len());
        let mut content = frame[header_size..end].to_vec();
        if major > 3 && (header.unsynchronisation || unsync) {
            content = unsynchronise(&content);
        }
        // `Frame::fieldData`: skip the data length indicator (whose value is the length).
        let field = if compression || data_length_indicator {
            let n = content.get(..4).map_or(0, synchsafe) as usize;
            content.get(4..).map(|c| c[..n.min(c.len())].to_vec()).unwrap_or_default()
        } else {
            content
        };
        let known = !compression && !encryption && !discarded(frame_major, &id);
        let id = if known { upgrade_id(frame_major, &id) } else { id };
        let text = known && id.first() == Some(&b'T');
        out.push(RawFrame { id, text, data: field });
        pos += size + header_size;
    }
    out
}

/// Decode a TagLib `String` from bytes in the given ID3v2 encoding, stopping at a NUL.
/// `bom` is the byte order mark to assume for BOM-less UTF-16 (encoding 1) data.
fn decode(bytes: &[u8], encoding: u8, bom: Option<[u8; 2]>) -> String {
    let s = match encoding {
        0 => bytes.iter().map(|&b| b as char).collect(),
        3 => String::from_utf8_lossy(bytes).into_owned(),
        _ => {
            let (le, data) = match encoding {
                1 => match bytes.get(..2) {
                    Some([0xFF, 0xFE]) => (true, &bytes[2..]),
                    Some([0xFE, 0xFF]) => (false, &bytes[2..]),
                    // TagLib rejects UTF-16 without a BOM, unless an earlier value had one.
                    _ => match bom {
                        Some([0xFF, 0xFE]) => (true, bytes),
                        Some([0xFE, 0xFF]) => (false, bytes),
                        _ => return String::new(),
                    },
                },
                2 => (false, bytes),
                // TagLib's `String::Type` 4 is UTF-16LE; anything else is decoded big-endian.
                4 => (true, bytes),
                _ => (false, bytes),
            };
            let units: Vec<u16> = data
                .as_chunks::<2>()
                .0
                .iter()
                .map(|&c| if le { u16::from_le_bytes(c) } else { u16::from_be_bytes(c) })
                .collect();
            String::from_utf16_lossy(&units)
        }
    };
    match s.find('\0') {
        Some(i) => s[..i].to_owned(),
        None => s,
    }
}

/// `TextIdentificationFrame::parseFields`: the frame's non-empty NUL-separated strings.
fn text_fields(data: &[u8]) -> Vec<String> {
    if data.len() < 2 {
        return Vec::new();
    }
    let encoding = data[0];
    let align = if encoding == 0 || encoding == 3 { 1 } else { 2 };
    // Strip trailing NULs, keeping whole code units.
    let mut last = data.len() - 1;
    while last > 0 && data[last] == 0 {
        last -= 1;
    }
    while !last.is_multiple_of(align) {
        last += 1;
    }
    let text = &data[1..(1 + last).min(data.len())];
    let mut parts = Vec::new();
    let mut start = 0;
    let mut i = 0;
    while i + align <= text.len() {
        if text[i..i + align].iter().all(|&b| b == 0) {
            parts.push(&text[start..i]);
            start = i + align;
        }
        i += align;
    }
    parts.push(&text[start..]);
    let mut bom = None;
    let mut out = Vec::new();
    for (n, part) in parts.into_iter().enumerate() {
        if part.is_empty() {
            continue;
        }
        if n == 0 && encoding == 1 {
            bom = part.get(..2).map(|b| [b[0], b[1]]);
        }
        out.push(decode(part, encoding, bom));
    }
    out
}

/// The text of an unknown frame's data, as `String(data.mid(1), data[0])`.
fn unknown_text(data: &[u8]) -> Option<String> {
    (data.len() >= 5).then(|| decode(&data[1..], data[0], None))
}

fn date_frames(header: &TagHeader, body: &[u8]) -> DateFrames {
    let frames = frames(header, body);
    let mut dates: Vec<(&'static str, Vec<String>)> = Vec::new();
    for f in &frames {
        if !f.text {
            continue;
        }
        if let Some(id) = DATE_IDS.iter().find(|d| d.as_bytes() == f.id.as_slice()) {
            dates.push((id, text_fields(&f.data)));
        }
    }

    // `FrameFactory::rebuildAggregateFrames`.
    let count = |id: &[u8]| frames.iter().filter(|f| f.id == id).count();
    if header.major < 4 && count(b"TDRC") == 1 && count(b"TDAT") == 1 {
        let tdat = frames.iter().find(|f| f.id == b"TDAT").filter(|f| !f.text);
        let tdrc = frames.iter().find(|f| f.id == b"TDRC").filter(|f| f.text);
        let date = tdat.and_then(|f| unknown_text(&f.data)).filter(|d| d.chars().count() == 4);
        if let (Some(_), Some(date)) = (tdrc, date)
            && let Some((_, values)) = dates.iter_mut().find(|(id, _)| *id == "TDRC")
            && values.len() == 1
            && values[0].chars().count() == 4
        {
            let d: Vec<char> = date.chars().collect();
            let mut text = format!("{}-{}{}-{}{}", values[0], d[2], d[3], d[0], d[1]);
            let time = (count(b"TIME") == 1)
                .then(|| frames.iter().find(|f| f.id == b"TIME").filter(|f| !f.text))
                .flatten()
                .and_then(|f| unknown_text(&f.data))
                .filter(|t| t.chars().count() == 4);
            if let Some(time) = time {
                let t: Vec<char> = time.chars().collect();
                text.push_str(&format!("T{}{}:{}{}", t[0], t[1], t[2], t[3]));
            }
            values[0] = text;
        }
    }
    dates
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    /// Build an ID3v2 tag of version `major` from `(id, body)` frames (v2.2 IDs are 3 bytes).
    pub(crate) fn tag(major: u8, frames: &[(&str, Vec<u8>)]) -> Vec<u8> {
        let mut body = Vec::new();
        for (id, data) in frames {
            body.extend_from_slice(id.as_bytes());
            let n = data.len() as u32;
            match major {
                2 => body.extend_from_slice(&n.to_be_bytes()[1..]),
                3 => body.extend_from_slice(&n.to_be_bytes()),
                _ => body.extend_from_slice(&[(n >> 21) as u8 & 0x7F, (n >> 14) as u8 & 0x7F, (n >> 7) as u8 & 0x7F, n as u8 & 0x7F]),
            }
            if major > 2 {
                body.extend_from_slice(&[0, 0]);
            }
            body.extend_from_slice(data);
        }
        body.extend_from_slice(&[0; 16]); // padding
        let n = body.len() as u32;
        let mut out = b"ID3".to_vec();
        out.extend_from_slice(&[major, 0, 0]);
        out.extend_from_slice(&[(n >> 21) as u8 & 0x7F, (n >> 14) as u8 & 0x7F, (n >> 7) as u8 & 0x7F, n as u8 & 0x7F]);
        out.extend_from_slice(&body);
        out
    }

    /// A Latin-1 text frame body.
    pub(crate) fn latin1(s: &str) -> Vec<u8> {
        let mut v = vec![0u8];
        v.extend(s.chars().map(|c| c as u8));
        v
    }

    fn dates_of(tag: &[u8]) -> DateFrames {
        let header = TagHeader::parse(tag[..10].try_into().unwrap()).unwrap();
        date_frames(&header, &tag[10..])
    }

    fn one(id: &'static str, v: &str) -> DateFrames {
        vec![(id, vec![v.to_owned()])]
    }

    #[test]
    fn v24_dates_are_raw_text() {
        for s in ["2016-08-16 12:00:00", "2016-8-5", "199", "Unknown"] {
            assert_eq!(dates_of(&tag(4, &[("TDRC", latin1(s))])), one("TDRC", s));
        }
        // Multiple values, trailing NULs, UTF-16 with a BOM on the first value only.
        assert_eq!(
            dates_of(&tag(4, &[("TDOR", latin1("2001\u{0}2002\u{0}\u{0}"))])),
            vec![("TDOR", vec!["2001".to_owned(), "2002".to_owned()])]
        );
        let mut utf16 = vec![1u8, 0xFF, 0xFE];
        for u in "1999\u{0}2000".encode_utf16() {
            utf16.extend_from_slice(&u.to_le_bytes());
        }
        assert_eq!(
            dates_of(&tag(4, &[("TDRL", utf16)])),
            vec![("TDRL", vec!["1999".to_owned(), "2000".to_owned()])]
        );
        assert_eq!(dates_of(&tag(4, &[("TRDC", latin1("2010"))])), one("TDRC", "2010"));
    }

    #[test]
    fn v23_year_date_time_are_aggregated_like_taglib() {
        let t = tag(3, &[("TYER", latin1("2019")), ("TDAT", latin1("2305")), ("TIME", latin1("2145"))]);
        assert_eq!(dates_of(&t), one("TDRC", "2019-05-23T21:45"));
        let t = tag(3, &[("TYER", latin1("2019")), ("TDAT", latin1("2305"))]);
        assert_eq!(dates_of(&t), one("TDRC", "2019-05-23"));
        // No digit checks; only lengths.
        let t = tag(3, &[("TYER", latin1("2019")), ("TDAT", latin1("ab12"))]);
        assert_eq!(dates_of(&t), one("TDRC", "2019-12-ab"));
        // A TYER that is not 4 characters is kept as is (and TDAT/TIME are dropped).
        let t = tag(3, &[("TYER", latin1("2016-8-5")), ("TDAT", latin1("2305"))]);
        assert_eq!(dates_of(&t), one("TDRC", "2016-8-5"));
        let t = tag(3, &[("TYER", latin1("199")), ("TORY", latin1("1970"))]);
        assert_eq!(dates_of(&t), vec![("TDRC", vec!["199".to_owned()]), ("TDOR", vec!["1970".to_owned()])]);
        // Two TDAT frames: no aggregation.
        let t = tag(3, &[("TYER", latin1("2019")), ("TDAT", latin1("2305")), ("TDAT", latin1("2405"))]);
        assert_eq!(dates_of(&t), one("TDRC", "2019"));
    }

    #[test]
    fn v22_and_itunes_ids_are_upgraded() {
        assert_eq!(dates_of(&tag(2, &[("TYE", latin1("1985"))])), one("TDRC", "1985"));
        assert_eq!(dates_of(&tag(2, &[("TOR", latin1("1984"))])), one("TDOR", "1984"));
        // iTunes: v2.2 IDs padded with a NUL inside a v2.3 tag.
        assert_eq!(dates_of(&tag(3, &[("TYE\0", latin1("1983"))])), one("TDRC", "1983"));
    }

    #[test]
    fn corrupt_tags_stop_cleanly() {
        // Frame size beyond the tag, invalid IDs, truncated headers: no panic, no dates.
        let mut t = tag(4, &[("TDRC", latin1("2000"))]);
        t[10 + 7] = 0x7F; // size byte
        assert_eq!(dates_of(&t), vec![]);
        assert_eq!(dates_of(&tag(4, &[("td!c", latin1("2000"))])), vec![]);
        let h = TagHeader::parse(&[b'I', b'D', b'3', 4, 0, 0x40, 0, 0, 0, 3]).unwrap();
        assert_eq!(date_frames(&h, &[0xFF, 0xFF, 0xFF]), vec![]);
        // Unsupported version / non-synchsafe tag size.
        assert!(TagHeader::parse(&[b'I', b'D', b'3', 5, 0, 0, 0, 0, 0, 0]).is_none());
        assert!(TagHeader::parse(&[b'I', b'D', b'3', 4, 0, 0, 0x80, 0, 0, 0]).is_none());
    }
}
