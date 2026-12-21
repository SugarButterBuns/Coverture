//! Gapless information for MP4/M4A files (AAC/ALAC), which symphonia's ISO-MP4 reader does not
//! apply: an edit list (`elst`) on the audio track, or the iTunes `iTunSMPB` tag, like ExoPlayer's
//! `Mp4Extractor`/`GaplessInfoHolder`.

use std::io::{Read, Seek, SeekFrom};

/// Encoder delay/padding for a track, in samples (frames) of the decoded stream.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GaplessInfo {
    /// Leading frames to discard.
    pub delay: u64,
    /// Number of valid frames after the delay, if known.
    pub valid_frames: Option<u64>,
}

const MAX_MOOV: u64 = 64 * 1024 * 1024;

fn be_u32(b: &[u8]) -> u32 {
    u32::from_be_bytes([b[0], b[1], b[2], b[3]])
}

fn be_u64(b: &[u8]) -> u64 {
    u64::from_be_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]])
}

/// Iterate the child boxes of `data`, yielding (type, payload).
fn boxes(data: &[u8]) -> impl Iterator<Item = ([u8; 4], &[u8])> {
    let mut pos = 0usize;
    std::iter::from_fn(move || {
        if pos + 8 > data.len() {
            return None;
        }
        let size = be_u32(&data[pos..]) as u64;
        let kind: [u8; 4] = data[pos + 4..pos + 8].try_into().ok()?;
        let (header, size) = match size {
            0 => (8, (data.len() - pos) as u64),
            1 => {
                if pos + 16 > data.len() {
                    return None;
                }
                (16, be_u64(&data[pos + 8..]))
            }
            s => (8, s),
        };
        let end = pos.checked_add(size as usize)?;
        if size < header as u64 || end > data.len() {
            return None;
        }
        let payload = &data[pos + header..end];
        pos = end;
        Some((kind, payload))
    })
}

fn child<'a>(data: &'a [u8], kind: &[u8; 4]) -> Option<&'a [u8]> {
    boxes(data).find(|(k, _)| k == kind).map(|(_, p)| p)
}

/// Read the `moov` box of an MP4 file into memory, if the file looks like MP4.
fn read_moov<R: Read + Seek>(r: &mut R) -> Option<Vec<u8>> {
    let mut pos = 0u64;
    let mut header = [0u8; 16];
    let mut first = true;
    loop {
        r.seek(SeekFrom::Start(pos)).ok()?;
        r.read_exact(&mut header[..8]).ok()?;
        let mut size = be_u32(&header) as u64;
        let kind: [u8; 4] = header[4..8].try_into().unwrap();
        if first {
            // Only parse things that start like an ISO BMFF / QuickTime file.
            if !matches!(&kind, b"ftyp" | b"moov" | b"wide" | b"free" | b"skip" | b"mdat") {
                return None;
            }
            first = false;
        }
        let mut header_len = 8;
        if size == 1 {
            r.read_exact(&mut header[8..16]).ok()?;
            size = be_u64(&header[8..]);
            header_len = 16;
        } else if size == 0 {
            let end = r.seek(SeekFrom::End(0)).ok()?;
            size = end - pos;
        }
        if size < header_len {
            return None;
        }
        if &kind == b"moov" {
            let len = size - header_len;
            if len > MAX_MOOV {
                return None;
            }
            r.seek(SeekFrom::Start(pos + header_len)).ok()?;
            let mut buf = vec![0u8; len as usize];
            r.read_exact(&mut buf).ok()?;
            return Some(buf);
        }
        pos += size;
    }
}

/// Parse an `iTunSMPB` value (" 00000000 00000840 000001CA 00000000003F31F6 ...").
pub fn parse_itunsmpb(value: &str) -> Option<GaplessInfo> {
    let parts: Vec<&str> = value.split_whitespace().collect();
    if parts.len() < 4 {
        return None;
    }
    let delay = u64::from_str_radix(parts[1], 16).ok()?;
    let _padding = u64::from_str_radix(parts[2], 16).ok()?;
    let valid = u64::from_str_radix(parts[3], 16).ok()?;
    if delay == 0 && valid == 0 {
        return None;
    }
    Some(GaplessInfo { delay, valid_frames: (valid > 0).then_some(valid) })
}

fn find_itunsmpb(moov: &[u8]) -> Option<GaplessInfo> {
    let udta = child(moov, b"udta")?;
    let meta = child(udta, b"meta")?;
    // ISO `meta` is a full box (4 bytes version/flags); QuickTime `meta` is not.
    let meta = if meta.len() >= 8 && &meta[4..8] == b"hdlr" { meta } else { meta.get(4..)? };
    let ilst = child(meta, b"ilst")?;
    for (kind, item) in boxes(ilst) {
        if &kind != b"----" {
            continue;
        }
        let name = child(item, b"name").and_then(|n| n.get(4..));
        if name != Some(b"iTunSMPB".as_slice()) {
            continue;
        }
        let data = child(item, b"data")?.get(8..)?;
        return parse_itunsmpb(std::str::from_utf8(data).ok()?);
    }
    None
}

/// Gapless info from the edit list of the first sound track, scaled to the track's sample rate.
fn find_edit_list(moov: &[u8]) -> Option<GaplessInfo> {
    let mvhd = child(moov, b"mvhd")?;
    let movie_timescale = match mvhd.first()? {
        1 => be_u32(mvhd.get(20..24)?),
        _ => be_u32(mvhd.get(12..16)?),
    } as u64;
    for (kind, trak) in boxes(moov) {
        if &kind != b"trak" {
            continue;
        }
        let mdia = child(trak, b"mdia")?;
        let hdlr = child(mdia, b"hdlr")?;
        if hdlr.get(8..12)? != b"soun" {
            continue;
        }
        let mdhd = child(mdia, b"mdhd")?;
        let media_timescale = match mdhd.first()? {
            1 => be_u32(mdhd.get(20..24)?),
            _ => be_u32(mdhd.get(12..16)?),
        } as u64;
        // Sample rate from the first sample entry (stsd), to scale media time to frames.
        let stsd = child(child(child(mdia, b"minf")?, b"stbl")?, b"stsd")?;
        let entry = stsd.get(8..)?;
        let sample_rate = be_u32(entry.get(8 + 24..8 + 28)?) >> 16;
        let elst = child(child(trak, b"edts")?, b"elst")?;
        let version = *elst.first()?;
        let count = be_u32(elst.get(4..8)?);
        if count != 1 {
            return None;
        }
        let (segment_duration, media_time) = if version == 1 {
            (be_u64(elst.get(8..16)?), be_u64(elst.get(16..24)?) as i64)
        } else {
            (be_u32(elst.get(8..12)?) as u64, be_u32(elst.get(12..16)?) as i32 as i64)
        };
        if media_time < 0 || movie_timescale == 0 || media_timescale == 0 {
            return None;
        }
        let rate = if sample_rate > 0 { sample_rate as u64 } else { media_timescale };
        let delay = media_time as u64 * rate / media_timescale;
        let valid = segment_duration as u128 * rate as u128 / movie_timescale as u128;
        if delay == 0 {
            // A plain "whole track" edit carries no gapless information.
            return None;
        }
        return Some(GaplessInfo { delay, valid_frames: (valid > 0).then_some(valid as u64) });
    }
    None
}

/// Read MP4 gapless info. Edit lists take precedence over `iTunSMPB` (as in ExoPlayer, where the
/// edit list is applied after the metadata was read). Returns `None` for non-MP4 data.
pub fn read_gapless<R: Read + Seek>(r: &mut R) -> Option<GaplessInfo> {
    let moov = read_moov(r)?;
    find_edit_list(&moov).or_else(|| find_itunsmpb(&moov))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn bx(kind: &[u8; 4], payload: &[u8]) -> Vec<u8> {
        let mut v = ((payload.len() + 8) as u32).to_be_bytes().to_vec();
        v.extend_from_slice(kind);
        v.extend_from_slice(payload);
        v
    }

    fn cat(parts: &[Vec<u8>]) -> Vec<u8> {
        parts.concat()
    }

    fn itunsmpb_udta(value: &str) -> Vec<u8> {
        let mean = bx(b"mean", &cat(&[vec![0; 4], b"com.apple.iTunes".to_vec()]));
        let name = bx(b"name", &cat(&[vec![0; 4], b"iTunSMPB".to_vec()]));
        let data = bx(b"data", &cat(&[vec![0, 0, 0, 1, 0, 0, 0, 0], value.as_bytes().to_vec()]));
        let item = bx(b"----", &cat(&[mean, name, data]));
        let ilst = bx(b"ilst", &item);
        let hdlr = bx(b"hdlr", &[0u8; 25]);
        // ISO full-box `meta` (version/flags first).
        let meta = bx(b"meta", &cat(&[vec![0; 4], hdlr, ilst]));
        bx(b"udta", &meta)
    }

    fn audio_trak(media_timescale: u32, sample_rate: u32, elst: Option<(u32, i32)>) -> Vec<u8> {
        let mut mdhd = vec![0u8; 24];
        mdhd[12..16].copy_from_slice(&media_timescale.to_be_bytes());
        let mut hdlr = vec![0u8; 24];
        hdlr[8..12].copy_from_slice(b"soun");
        // stsd: version/flags, entry count, then one 36-byte `mp4a` entry.
        let mut entry = vec![0u8; 28];
        entry[24..28].copy_from_slice(&(sample_rate << 16).to_be_bytes());
        let stsd = bx(b"stsd", &cat(&[vec![0, 0, 0, 0, 0, 0, 0, 1], bx(b"mp4a", &entry)]));
        let minf = bx(b"minf", &bx(b"stbl", &stsd));
        let mdia = bx(b"mdia", &cat(&[bx(b"mdhd", &mdhd), bx(b"hdlr", &hdlr), minf]));
        let mut parts = vec![bx(b"tkhd", &[0u8; 84])];
        if let Some((duration, media_time)) = elst {
            let mut e = vec![0, 0, 0, 0, 0, 0, 0, 1];
            e.extend_from_slice(&duration.to_be_bytes());
            e.extend_from_slice(&media_time.to_be_bytes());
            e.extend_from_slice(&[0, 1, 0, 0]);
            parts.push(bx(b"edts", &bx(b"elst", &e)));
        }
        parts.push(mdia);
        bx(b"trak", &cat(&parts))
    }

    fn mp4(movie_timescale: u32, trak: Vec<u8>, udta: Option<Vec<u8>>) -> Vec<u8> {
        let mut mvhd = vec![0u8; 100];
        mvhd[12..16].copy_from_slice(&movie_timescale.to_be_bytes());
        let mut moov = vec![bx(b"mvhd", &mvhd), trak];
        moov.extend(udta);
        cat(&[bx(b"ftyp", b"M4A \0\0\0\0M4A mp42isom"), bx(b"moov", &cat(&moov)), bx(b"mdat", &[0; 16])])
    }

    #[test]
    fn itunsmpb_value() {
        let v = " 00000000 00000840 000001CA 00000000003F31F6 00000000 00000000";
        assert_eq!(parse_itunsmpb(v), Some(GaplessInfo { delay: 0x840, valid_frames: Some(0x3F31F6) }));
        assert_eq!(parse_itunsmpb(" 00000000 00000000 00000000 0000000000000000"), None);
        assert_eq!(parse_itunsmpb("garbage"), None);
    }

    #[test]
    fn itunsmpb_in_file() {
        let file = mp4(
            1000,
            audio_trak(44100, 44100, None),
            Some(itunsmpb_udta(" 00000000 00000840 00000100 0000000000010000 00000000")),
        );
        assert_eq!(
            read_gapless(&mut Cursor::new(file)),
            Some(GaplessInfo { delay: 0x840, valid_frames: Some(0x10000) })
        );
    }

    #[test]
    fn edit_list_takes_precedence() {
        // Movie timescale 1000 (ms), 2112-frame delay, 1 s of audio.
        let file = mp4(
            1000,
            audio_trak(44100, 44100, Some((1000, 2112))),
            Some(itunsmpb_udta(" 00000000 00000840 00000100 0000000000010000")),
        );
        assert_eq!(
            read_gapless(&mut Cursor::new(file)),
            Some(GaplessInfo { delay: 2112, valid_frames: Some(44100) })
        );
        // A whole-track edit (media time 0) carries no information: fall back to iTunSMPB.
        let file = mp4(
            1000,
            audio_trak(44100, 44100, Some((1000, 0))),
            Some(itunsmpb_udta(" 00000000 00000840 00000100 0000000000010000")),
        );
        assert_eq!(read_gapless(&mut Cursor::new(file)).unwrap().delay, 0x840);
    }

    #[test]
    fn non_mp4_is_ignored() {
        assert_eq!(read_gapless(&mut Cursor::new(b"RIFF\x24\0\0\0WAVEfmt ".to_vec())), None);
        assert_eq!(read_gapless(&mut Cursor::new(Vec::new())), None);
    }
}
