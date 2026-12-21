//! Low-level encodings used by the DEX format: LEB128, MUTF-8, Adler-32.

/// Appends `v` as unsigned LEB128.
pub fn write_uleb128(out: &mut Vec<u8>, mut v: u32) {
    loop {
        let byte = (v & 0x7f) as u8;
        v >>= 7;
        if v == 0 {
            out.push(byte);
            return;
        }
        out.push(byte | 0x80);
    }
}

/// Appends `v` as signed LEB128.
pub fn write_sleb128(out: &mut Vec<u8>, mut v: i32) {
    loop {
        let byte = (v & 0x7f) as u8;
        v >>= 7; // arithmetic shift
        let done = (v == 0 && byte & 0x40 == 0) || (v == -1 && byte & 0x40 != 0);
        if done {
            out.push(byte);
            return;
        }
        out.push(byte | 0x80);
    }
}

/// Decodes unsigned LEB128 (max 5 bytes); returns the value and bytes read.
pub fn read_uleb128(data: &[u8]) -> Option<(u32, usize)> {
    let mut result: u32 = 0;
    for (i, &b) in data.iter().take(5).enumerate() {
        result |= ((b & 0x7f) as u32) << (7 * i);
        if b & 0x80 == 0 {
            return Some((result, i + 1));
        }
    }
    None
}

/// Decodes signed LEB128 (max 5 bytes); returns the value and bytes read.
pub fn read_sleb128(data: &[u8]) -> Option<(i32, usize)> {
    let mut result: i32 = 0;
    for (i, &b) in data.iter().take(5).enumerate() {
        result |= ((b & 0x7f) as i32) << (7 * i);
        if b & 0x80 == 0 {
            let shift = 7 * (i + 1);
            if shift < 32 && b & 0x40 != 0 {
                result |= -1i32 << shift;
            }
            return Some((result, i + 1));
        }
    }
    None
}

/// Encodes a string as Modified UTF-8 (no terminator). Returns the bytes and
/// the length in UTF-16 code units (the `utf16_size` of `string_data_item`).
pub fn mutf8(s: &str) -> (Vec<u8>, u32) {
    let mut out = Vec::with_capacity(s.len());
    let mut units = 0u32;
    for u in s.encode_utf16() {
        units += 1;
        match u {
            0x0001..=0x007f => out.push(u as u8),
            0x0000 | 0x0080..=0x07ff => {
                out.push(0xc0 | (u >> 6) as u8);
                out.push(0x80 | (u & 0x3f) as u8);
            }
            _ => {
                out.push(0xe0 | (u >> 12) as u8);
                out.push(0x80 | ((u >> 6) & 0x3f) as u8);
                out.push(0x80 | (u & 0x3f) as u8);
            }
        }
    }
    (out, units)
}

/// Compares strings the way the DEX format orders `string_ids`: by UTF-16 code
/// unit values (which is what ART's verifier checks), not by UTF-8 bytes.
pub fn cmp_utf16(a: &str, b: &str) -> std::cmp::Ordering {
    a.encode_utf16().cmp(b.encode_utf16())
}

/// Adler-32, as used for the DEX header checksum.
pub fn adler32(data: &[u8]) -> u32 {
    const MOD: u32 = 65521;
    let (mut a, mut b) = (1u32, 0u32);
    // 5552 is the largest n such that 255n(n+1)/2 + (n+1)(MOD-1) fits in u32.
    for chunk in data.chunks(5552) {
        for &x in chunk {
            a += x as u32;
            b += a;
        }
        a %= MOD;
        b %= MOD;
    }
    (b << 16) | a
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uleb_roundtrip_and_vectors() {
        let cases: &[(u32, &[u8])] = &[
            (0, &[0x00]),
            (1, &[0x01]),
            (127, &[0x7f]),
            (128, &[0x80, 0x01]),
            (16256, &[0x80, 0x7f]),
            (0x3fff, &[0xff, 0x7f]),
            (0x4000, &[0x80, 0x80, 0x01]),
            (u32::MAX, &[0xff, 0xff, 0xff, 0xff, 0x0f]),
        ];
        for &(v, enc) in cases {
            let mut out = Vec::new();
            write_uleb128(&mut out, v);
            assert_eq!(out, enc, "uleb {v}");
            assert_eq!(read_uleb128(&out), Some((v, enc.len())));
        }
    }

    #[test]
    fn sleb_roundtrip_and_vectors() {
        // Vectors from the DEX format documentation.
        let cases: &[(i32, &[u8])] = &[
            (0, &[0x00]),
            (1, &[0x01]),
            (-1, &[0x7f]),
            (-128, &[0x80, 0x7f]),
            (63, &[0x3f]),
            (64, &[0xc0, 0x00]),
            (-64, &[0x40]),
            (-65, &[0xbf, 0x7f]),
        ];
        for &(v, enc) in cases {
            let mut out = Vec::new();
            write_sleb128(&mut out, v);
            assert_eq!(out, enc, "sleb {v}");
            assert_eq!(read_sleb128(&out), Some((v, enc.len())));
        }
        for v in [i32::MIN, i32::MAX, -1_000_000, 1_000_000, 8191, -8192] {
            let mut out = Vec::new();
            write_sleb128(&mut out, v);
            assert_eq!(read_sleb128(&out).unwrap().0, v);
        }
    }

    #[test]
    fn mutf8_encoding() {
        assert_eq!(mutf8("abc"), (b"abc".to_vec(), 3));
        assert_eq!(mutf8("\0"), (vec![0xc0, 0x80], 1));
        assert_eq!(mutf8("\u{e9}"), (vec![0xc3, 0xa9], 1));
        assert_eq!(mutf8("\u{20ac}"), (vec![0xe2, 0x82, 0xac], 1));
        // Supplementary characters become two 3-byte surrogates.
        assert_eq!(mutf8("\u{1f600}"), (vec![0xed, 0xa0, 0xbd, 0xed, 0xb8, 0x80], 2));
    }

    #[test]
    fn utf16_order() {
        use std::cmp::Ordering::*;
        assert_eq!(cmp_utf16("a", "b"), Less);
        assert_eq!(cmp_utf16("ab", "a"), Greater);
        // U+FFFF sorts after a surrogate pair in UTF-16, unlike in UTF-8.
        assert_eq!(cmp_utf16("\u{ffff}", "\u{10000}"), Greater);
        assert_eq!("\u{ffff}".cmp("\u{10000}"), Less);
    }

    #[test]
    fn adler() {
        assert_eq!(adler32(b""), 1);
        assert_eq!(adler32(b"Wikipedia"), 0x11E6_0398);
        let big = vec![0xffu8; 100_000];
        // Reference value computed by the naive definition.
        let (mut a, mut b) = (1u64, 0u64);
        for &x in &big {
            a = (a + x as u64) % 65521;
            b = (b + a) % 65521;
        }
        assert_eq!(adler32(&big), ((b << 16) | a) as u32);
    }
}
