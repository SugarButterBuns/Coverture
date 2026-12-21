//! Minimal ZIP reader and APK-oriented ZIP writer (pure Rust; DEFLATE via
//! `miniz_oxide`).
//!
//! The writer produces deterministic archives (fixed timestamps) and does the
//! job of `zipalign`: the data of a STORED entry can be aligned to any power
//! of two by padding the local header's extra field, using the `0xD935`
//! "Android alignment" extra field that `zipalign`/`apksigner` also write.

use anyhow::{bail, Context, Result};

const LOCAL_SIG: u32 = 0x0403_4b50;
const CENTRAL_SIG: u32 = 0x0201_4b50;
const EOCD_SIG: u32 = 0x0605_4b50;
/// Extra field ID used by Android tools to pad local headers for alignment.
pub const ALIGNMENT_EXTRA_ID: u16 = 0xd935;
/// DOS date for 1981-01-01 (time 00:00): a fixed, valid timestamp.
const DOS_DATE: u16 = (1 << 9) | (1 << 5) | 1;

pub fn crc32(data: &[u8]) -> u32 {
    static TABLE: std::sync::OnceLock<[u32; 256]> = std::sync::OnceLock::new();
    let table = TABLE.get_or_init(|| {
        let mut t = [0u32; 256];
        for (i, e) in t.iter_mut().enumerate() {
            let mut c = i as u32;
            for _ in 0..8 {
                c = if c & 1 != 0 { 0xedb8_8320 ^ (c >> 1) } else { c >> 1 };
            }
            *e = c;
        }
        t
    });
    let mut c = 0xffff_ffffu32;
    for &b in data {
        c = table[((c ^ b as u32) & 0xff) as usize] ^ (c >> 8);
    }
    !c
}

/// An entry read from an archive (always decompressed).
#[derive(Clone, Debug)]
pub struct Entry {
    pub name: String,
    pub data: Vec<u8>,
}

/// Where an entry lives inside an archive.
#[derive(Clone, Debug)]
pub struct EntryLocation {
    pub name: String,
    pub method: u16,
    pub crc: u32,
    pub compressed_size: u32,
    pub size: u32,
    /// Absolute offset of the entry's (possibly compressed) data.
    pub data_offset: u64,
}

fn u16_at(d: &[u8], at: usize) -> Result<u16> {
    Ok(u16::from_le_bytes(d.get(at..at + 2).context("zip: truncated")?.try_into()?))
}

fn u32_at(d: &[u8], at: usize) -> Result<u32> {
    Ok(u32::from_le_bytes(d.get(at..at + 4).context("zip: truncated")?.try_into()?))
}

/// End-of-central-directory info.
#[derive(Clone, Copy, Debug)]
pub struct Eocd {
    pub offset: usize,
    pub cd_offset: usize,
    pub cd_size: usize,
    pub entries: usize,
}

pub fn find_eocd(d: &[u8]) -> Result<Eocd> {
    if d.len() < 22 {
        bail!("zip: too small");
    }
    let min = d.len().saturating_sub(22 + 0xffff);
    for at in (min..=d.len() - 22).rev() {
        if u32_at(d, at)? == EOCD_SIG && at + 22 + u16_at(d, at + 20)? as usize == d.len() {
            return Ok(Eocd {
                offset: at,
                entries: u16_at(d, at + 10)? as usize,
                cd_size: u32_at(d, at + 12)? as usize,
                cd_offset: u32_at(d, at + 16)? as usize,
            });
        }
    }
    bail!("zip: end of central directory not found")
}

/// Lists entries via the central directory.
pub fn list(d: &[u8]) -> Result<Vec<EntryLocation>> {
    let eocd = find_eocd(d)?;
    let mut at = eocd.cd_offset;
    let mut out = Vec::with_capacity(eocd.entries);
    for _ in 0..eocd.entries {
        if u32_at(d, at)? != CENTRAL_SIG {
            bail!("zip: bad central directory entry");
        }
        let flags = u16_at(d, at + 8)?;
        if flags & 1 != 0 {
            bail!("zip: encrypted entries unsupported");
        }
        let method = u16_at(d, at + 10)?;
        let crc = u32_at(d, at + 16)?;
        let compressed_size = u32_at(d, at + 20)?;
        let size = u32_at(d, at + 24)?;
        let name_len = u16_at(d, at + 28)? as usize;
        let extra_len = u16_at(d, at + 30)? as usize;
        let comment_len = u16_at(d, at + 32)? as usize;
        let local_header_offset = u32_at(d, at + 42)?;
        let name = String::from_utf8_lossy(d.get(at + 46..at + 46 + name_len).context("zip: truncated")?).into_owned();
        let lh = local_header_offset as usize;
        if u32_at(d, lh)? != LOCAL_SIG {
            bail!("zip: bad local header for {name}");
        }
        let data_offset = (lh + 30 + u16_at(d, lh + 26)? as usize + u16_at(d, lh + 28)? as usize) as u64;
        out.push(EntryLocation { name, method, crc, compressed_size, size, data_offset });
        at += 46 + name_len + extra_len + comment_len;
    }
    Ok(out)
}

/// Reads and decompresses every entry, checking CRCs (tests read APKs back).
#[cfg(test)]
pub fn read_all(d: &[u8]) -> Result<Vec<Entry>> {
    list(d)?.into_iter().map(|loc| Ok(Entry { data: read_entry(d, &loc.name)?.context("zip: entry vanished")?, name: loc.name })).collect()
}

/// Reads and decompresses one entry, if the archive has it.
pub fn read_entry(d: &[u8], name: &str) -> Result<Option<Vec<u8>>> {
    let Some(loc) = list(d)?.into_iter().find(|l| l.name == name) else { return Ok(None) };
    let start = loc.data_offset as usize;
    let raw = d.get(start..start + loc.compressed_size as usize).context("zip: truncated entry")?;
    let data = match loc.method {
        0 => raw.to_vec(),
        8 => miniz_oxide::inflate::decompress_to_vec(raw).map_err(|e| anyhow::anyhow!("zip: inflating {name}: {e:?}"))?,
        m => bail!("zip: {name} uses unsupported method {m}"),
    };
    if data.len() != loc.size as usize || crc32(&data) != loc.crc {
        bail!("zip: {name} is corrupt");
    }
    Ok(Some(data))
}

/// How to write an entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Store {
    /// Deflate (falls back to stored if deflate doesn't make it smaller).
    Deflate,
    /// Stored, with the data aligned to this many bytes (1 = unaligned).
    Aligned(u32),
}

/// Writes a ZIP archive into memory.
pub struct Writer {
    out: Vec<u8>,
    central: Vec<u8>,
    count: usize,
    names: std::collections::HashSet<String>,
}

impl Default for Writer {
    fn default() -> Self {
        Self::new()
    }
}

impl Writer {
    pub fn new() -> Self {
        Writer { out: Vec::new(), central: Vec::new(), count: 0, names: Default::default() }
    }

    pub fn add(&mut self, name: &str, data: &[u8], how: Store) -> Result<()> {
        if !self.names.insert(name.to_string()) {
            bail!("zip: duplicate entry {name}");
        }
        let crc = crc32(data);
        let (method, payload, align): (u16, std::borrow::Cow<[u8]>, u32) = match how {
            Store::Deflate => {
                let compressed = miniz_oxide::deflate::compress_to_vec(data, 9);
                if compressed.len() < data.len() {
                    (8, compressed.into(), 1)
                } else {
                    (0, data.into(), 4)
                }
            }
            Store::Aligned(a) => (0, data.into(), a.max(1)),
        };
        if payload.len() > u32::MAX as usize || self.out.len() > u32::MAX as usize {
            bail!("zip: archive too large (zip64 unsupported)");
        }
        let flags: u16 = if name.is_ascii() { 0 } else { 0x0800 };
        let version: u16 = if method == 8 { 20 } else { 10 };
        let offset = self.out.len();
        let name_b = name.as_bytes();
        let mut extra = Vec::new();
        if align > 1 {
            let unpadded = offset + 30 + name_b.len() + 6;
            let pad = (align as usize - unpadded % align as usize) % align as usize;
            extra.extend_from_slice(&ALIGNMENT_EXTRA_ID.to_le_bytes());
            extra.extend_from_slice(&((2 + pad) as u16).to_le_bytes());
            extra.extend_from_slice(&(align.min(0xffff) as u16).to_le_bytes());
            extra.resize(6 + pad, 0);
        }
        let o = &mut self.out;
        o.extend_from_slice(&LOCAL_SIG.to_le_bytes());
        o.extend_from_slice(&version.to_le_bytes());
        o.extend_from_slice(&flags.to_le_bytes());
        o.extend_from_slice(&method.to_le_bytes());
        o.extend_from_slice(&0u16.to_le_bytes()); // time
        o.extend_from_slice(&DOS_DATE.to_le_bytes());
        o.extend_from_slice(&crc.to_le_bytes());
        o.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        o.extend_from_slice(&(data.len() as u32).to_le_bytes());
        o.extend_from_slice(&(name_b.len() as u16).to_le_bytes());
        o.extend_from_slice(&(extra.len() as u16).to_le_bytes());
        o.extend_from_slice(name_b);
        o.extend_from_slice(&extra);
        debug_assert_eq!(o.len() % align as usize, 0);
        o.extend_from_slice(&payload);

        let c = &mut self.central;
        c.extend_from_slice(&CENTRAL_SIG.to_le_bytes());
        c.extend_from_slice(&version.to_le_bytes()); // version made by (MS-DOS)
        c.extend_from_slice(&version.to_le_bytes());
        c.extend_from_slice(&flags.to_le_bytes());
        c.extend_from_slice(&method.to_le_bytes());
        c.extend_from_slice(&0u16.to_le_bytes());
        c.extend_from_slice(&DOS_DATE.to_le_bytes());
        c.extend_from_slice(&crc.to_le_bytes());
        c.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        c.extend_from_slice(&(data.len() as u32).to_le_bytes());
        c.extend_from_slice(&(name_b.len() as u16).to_le_bytes());
        c.extend_from_slice(&0u16.to_le_bytes()); // extra
        c.extend_from_slice(&0u16.to_le_bytes()); // comment
        c.extend_from_slice(&0u16.to_le_bytes()); // disk
        c.extend_from_slice(&0u16.to_le_bytes()); // internal attrs
        c.extend_from_slice(&0u32.to_le_bytes()); // external attrs
        c.extend_from_slice(&(offset as u32).to_le_bytes());
        c.extend_from_slice(name_b);
        self.count += 1;
        Ok(())
    }

    /// Finishes the archive. Returns the bytes and the central directory offset.
    pub fn finish(mut self) -> Result<(Vec<u8>, usize)> {
        if self.count > 0xffff {
            bail!("zip: too many entries (zip64 unsupported)");
        }
        let cd_offset = self.out.len();
        let cd_size = self.central.len();
        self.out.extend_from_slice(&self.central);
        let o = &mut self.out;
        o.extend_from_slice(&EOCD_SIG.to_le_bytes());
        o.extend_from_slice(&0u16.to_le_bytes());
        o.extend_from_slice(&0u16.to_le_bytes());
        o.extend_from_slice(&(self.count as u16).to_le_bytes());
        o.extend_from_slice(&(self.count as u16).to_le_bytes());
        o.extend_from_slice(&(cd_size as u32).to_le_bytes());
        o.extend_from_slice(&(cd_offset as u32).to_le_bytes());
        o.extend_from_slice(&0u16.to_le_bytes());
        Ok((self.out, cd_offset))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc_vector() {
        assert_eq!(crc32(b"123456789"), 0xcbf4_3926);
    }

    #[test]
    fn roundtrip_with_alignment() {
        let mut w = Writer::new();
        let text = b"hello hello hello hello hello hello".repeat(20);
        w.add("a.txt", &text, Store::Deflate).unwrap();
        w.add("resources.arsc", &[1, 2, 3], Store::Aligned(4)).unwrap();
        w.add("lib/x86_64/libfoo.so", &[9u8; 1000], Store::Aligned(16384)).unwrap();
        w.add("tiny", b"x", Store::Deflate).unwrap();
        assert!(w.add("tiny", b"x", Store::Deflate).is_err());
        let (zip, cd) = w.finish().unwrap();
        assert_eq!(find_eocd(&zip).unwrap().cd_offset, cd);
        let locs = list(&zip).unwrap();
        assert_eq!(locs[0].method, 8);
        assert_eq!(locs[1].data_offset % 4, 0);
        assert_eq!(locs[2].data_offset % 16384, 0);
        assert_eq!(locs[3].method, 0); // incompressible -> stored
        let entries = read_all(&zip).unwrap();
        assert_eq!(entries[0].data, text);
        assert_eq!(entries[2].data, vec![9u8; 1000]);
    }
}
