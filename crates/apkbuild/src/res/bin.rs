//! Little-endian chunk writing and string pools: the building blocks shared by
//! `resources.arsc` and binary XML (`ResourceTypes.h` in the platform sources).

use std::collections::HashMap;

pub const RES_STRING_POOL_TYPE: u16 = 0x0001;
pub const RES_TABLE_TYPE: u16 = 0x0002;
pub const RES_XML_TYPE: u16 = 0x0003;
pub const RES_XML_START_NAMESPACE_TYPE: u16 = 0x0100;
pub const RES_XML_END_NAMESPACE_TYPE: u16 = 0x0101;
pub const RES_XML_START_ELEMENT_TYPE: u16 = 0x0102;
pub const RES_XML_END_ELEMENT_TYPE: u16 = 0x0103;
pub const RES_XML_RESOURCE_MAP_TYPE: u16 = 0x0180;
pub const RES_TABLE_PACKAGE_TYPE: u16 = 0x0200;
pub const RES_TABLE_TYPE_TYPE: u16 = 0x0201;
pub const RES_TABLE_TYPE_SPEC_TYPE: u16 = 0x0202;

const UTF8_FLAG: u32 = 1 << 8;
pub const NO_INDEX: u32 = 0xffff_ffff;

/// A growable little-endian byte buffer.
#[derive(Default)]
pub struct Buf(pub Vec<u8>);

impl Buf {
    pub fn new() -> Self {
        Buf(Vec::new())
    }
    pub fn len(&self) -> usize {
        self.0.len()
    }
    pub fn u8(&mut self, v: u8) {
        self.0.push(v);
    }
    pub fn u16(&mut self, v: u16) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    pub fn u32(&mut self, v: u32) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    pub fn bytes(&mut self, b: &[u8]) {
        self.0.extend_from_slice(b);
    }
    pub fn align4(&mut self) {
        while !self.0.len().is_multiple_of(4) {
            self.0.push(0);
        }
    }
    pub fn set_u32(&mut self, at: usize, v: u32) {
        self.0[at..at + 4].copy_from_slice(&v.to_le_bytes());
    }
    /// Starts a chunk: writes its header with a placeholder size and returns
    /// where it begins, for [`Buf::end_chunk`].
    pub fn begin_chunk(&mut self, ty: u16, header_size: u16) -> usize {
        let at = self.len();
        self.u16(ty);
        self.u16(header_size);
        self.u32(0);
        at
    }
    /// Fills in the size of the chunk started at `at`.
    pub fn end_chunk(&mut self, at: usize) {
        let size = (self.len() - at) as u32;
        self.set_u32(at + 4, size);
    }
}

/// A string pool without styles. Strings keep the order they were first added.
#[derive(Default)]
pub struct StringPool {
    strings: Vec<String>,
    index: HashMap<String, u32>,
}

impl StringPool {
    pub fn new() -> Self {
        Self::default()
    }
    /// Index of `s`, adding it if it is new.
    pub fn add(&mut self, s: &str) -> u32 {
        if let Some(&i) = self.index.get(s) {
            return i;
        }
        let i = self.strings.len() as u32;
        self.strings.push(s.to_string());
        self.index.insert(s.to_string(), i);
        i
    }
    /// Adds `s` as a new entry even if an equal string exists (binary XML keeps
    /// attribute names that carry a resource ID apart from plain strings).
    pub fn push(&mut self, s: &str) -> u32 {
        let i = self.strings.len() as u32;
        self.strings.push(s.to_string());
        self.index.entry(s.to_string()).or_insert(i);
        i
    }
    pub fn get(&self, s: &str) -> Option<u32> {
        self.index.get(s).copied()
    }
    /// Writes the `RES_STRING_POOL_TYPE` chunk.
    pub fn write(&self, out: &mut Buf, utf8: bool) {
        let start = out.begin_chunk(RES_STRING_POOL_TYPE, 28);
        out.u32(self.strings.len() as u32);
        out.u32(0); // styles
        out.u32(if utf8 { UTF8_FLAG } else { 0 });
        let strings_start_at = out.len();
        out.u32(0);
        out.u32(0); // stylesStart
        let mut data = Buf::new();
        let mut offsets = Vec::with_capacity(self.strings.len());
        for s in &self.strings {
            offsets.push(data.len() as u32);
            if utf8 {
                let units = s.encode_utf16().count();
                len8(&mut data, units);
                len8(&mut data, s.len());
                data.bytes(s.as_bytes());
                data.u8(0);
            } else {
                let units: Vec<u16> = s.encode_utf16().collect();
                len16(&mut data, units.len());
                for u in units {
                    data.u16(u);
                }
                data.u16(0);
            }
        }
        data.align4();
        for o in offsets {
            out.u32(o);
        }
        let strings_start = (out.len() - start) as u32;
        out.set_u32(strings_start_at, strings_start);
        out.bytes(&data.0);
        out.end_chunk(start);
    }
}

/// UTF-8 pool length: one byte below 0x80, else two with the high bit set.
fn len8(b: &mut Buf, n: usize) {
    assert!(n < 0x8000, "string too long for a string pool");
    if n > 0x7f {
        b.u8(((n >> 8) as u8) | 0x80);
    }
    b.u8(n as u8);
}

/// UTF-16 pool length: one unit below 0x8000, else two with the high bit set.
fn len16(b: &mut Buf, n: usize) {
    assert!(n < 0x8000_0000, "string too long for a string pool");
    if n > 0x7fff {
        b.u16(((n >> 16) as u16) | 0x8000);
    }
    b.u16(n as u16);
}

/// Reads a string pool chunk (used for the framework's table and manifest).
pub fn read_pool(d: &[u8]) -> anyhow::Result<Vec<String>> {
    use anyhow::Context;
    let rd32 = |at: usize| -> anyhow::Result<u32> {
        Ok(u32::from_le_bytes(d.get(at..at + 4).context("string pool truncated")?.try_into()?))
    };
    let count = rd32(8)? as usize;
    let flags = rd32(16)?;
    let strings_start = rd32(20)? as usize;
    let header = u16::from_le_bytes([d[2], d[3]]) as usize;
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let mut at = strings_start + rd32(header + i * 4)? as usize;
        if flags & UTF8_FLAG != 0 {
            let skip = |at: &mut usize| -> anyhow::Result<usize> {
                let b = *d.get(*at).context("string pool truncated")? as usize;
                *at += 1;
                if b & 0x80 != 0 {
                    let b2 = *d.get(*at).context("string pool truncated")? as usize;
                    *at += 1;
                    Ok(((b & 0x7f) << 8) | b2)
                } else {
                    Ok(b)
                }
            };
            skip(&mut at)?;
            let n = skip(&mut at)?;
            let bytes = d.get(at..at + n).context("string pool truncated")?;
            out.push(String::from_utf8_lossy(bytes).into_owned());
        } else {
            let u = |at: usize| -> anyhow::Result<usize> {
                Ok(u16::from_le_bytes(d.get(at..at + 2).context("string pool truncated")?.try_into()?) as usize)
            };
            let mut n = u(at)?;
            at += 2;
            if n & 0x8000 != 0 {
                n = ((n & 0x7fff) << 16) | u(at)?;
                at += 2;
            }
            let units: anyhow::Result<Vec<u16>> = (0..n).map(|k| u(at + k * 2).map(|v| v as u16)).collect();
            out.push(String::from_utf16_lossy(&units?));
        }
    }
    Ok(out)
}
