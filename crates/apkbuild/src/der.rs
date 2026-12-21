//! Minimal DER reader/writer — just what PKCS#12 parsing and the debug
//! certificate need. Kept local (instead of the `der`/`x509-cert` typed APIs)
//! because PKCS#12 files are walked generically and the shapes we need are few.

use anyhow::{bail, Context, Result};

pub const INTEGER: u8 = 0x02;
pub const BIT_STRING: u8 = 0x03;
pub const OCTET_STRING: u8 = 0x04;
pub const NULL: u8 = 0x05;
pub const OID: u8 = 0x06;
pub const UTF8_STRING: u8 = 0x0c;
pub const PRINTABLE_STRING: u8 = 0x13;
pub const UTC_TIME: u8 = 0x17;
pub const GENERALIZED_TIME: u8 = 0x18;
pub const BMP_STRING: u8 = 0x1e;
pub const SEQUENCE: u8 = 0x30;
pub const SET: u8 = 0x31;

/// One TLV element.
#[derive(Clone, Copy, Debug)]
pub struct Tlv<'a> {
    pub tag: u8,
    pub value: &'a [u8],
    /// The complete encoding (tag + length + value).
    pub raw: &'a [u8],
}

impl<'a> Tlv<'a> {
    /// Children of a constructed element.
    pub fn children(&self) -> Result<Vec<Tlv<'a>>> {
        let mut r = Reader::new(self.value);
        let mut out = Vec::new();
        while !r.is_empty() {
            out.push(r.read()?);
        }
        Ok(out)
    }

    pub fn expect(self, tag: u8) -> Result<Self> {
        if self.tag != tag {
            bail!("DER: expected tag {tag:#04x}, found {:#04x}", self.tag);
        }
        Ok(self)
    }

    /// Small non-negative INTEGER.
    pub fn as_u64(&self) -> Result<u64> {
        if self.tag != INTEGER || self.value.is_empty() || self.value.len() > 9 || self.value[0] & 0x80 != 0 {
            bail!("DER: not a small non-negative INTEGER");
        }
        Ok(self.value.iter().fold(0u64, |a, &b| a << 8 | b as u64))
    }

    /// Dotted OID string.
    pub fn as_oid(&self) -> Result<String> {
        if self.tag != OID || self.value.is_empty() {
            bail!("DER: not an OID");
        }
        let mut parts: Vec<u64> = Vec::new();
        let mut acc: u64 = 0;
        for &b in self.value {
            acc = acc << 7 | (b & 0x7f) as u64;
            if b & 0x80 == 0 {
                if parts.is_empty() {
                    let first = (acc / 40).min(2);
                    parts.push(first);
                    parts.push(acc - first * 40);
                } else {
                    parts.push(acc);
                }
                acc = 0;
            }
        }
        Ok(parts.iter().map(|p| p.to_string()).collect::<Vec<_>>().join("."))
    }

    /// Contents of an OCTET STRING, concatenating the segments of a
    /// (BER) constructed one.
    pub fn octets(&self) -> Result<Vec<u8>> {
        match self.tag {
            OCTET_STRING => Ok(self.value.to_vec()),
            t if t == OCTET_STRING | 0x20 => {
                let mut out = Vec::new();
                for c in self.children()? {
                    out.extend(c.octets()?);
                }
                Ok(out)
            }
            t => bail!("DER: expected OCTET STRING, found {t:#04x}"),
        }
    }
}

/// Sequential reader over concatenated TLVs.
pub struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Reader { data, pos: 0 }
    }

    pub fn is_empty(&self) -> bool {
        self.pos >= self.data.len()
    }

    pub fn read(&mut self) -> Result<Tlv<'a>> {
        let start = self.pos;
        let d = self.data;
        let tag = *d.get(self.pos).context("DER: truncated tag")?;
        if tag & 0x1f == 0x1f {
            bail!("DER: high tag numbers unsupported");
        }
        self.pos += 1;
        let first = *d.get(self.pos).context("DER: truncated length")?;
        self.pos += 1;
        let len = if first < 0x80 {
            first as usize
        } else if first == 0x80 {
            // Indefinite length (BER). Find the end-of-contents marker by
            // walking children.
            let mut inner = Reader::new(&d[self.pos..]);
            loop {
                if inner.data.get(inner.pos..inner.pos + 2) == Some(&[0, 0]) {
                    break;
                }
                inner.read()?;
            }
            let value = &d[self.pos..self.pos + inner.pos];
            self.pos += inner.pos + 2;
            return Ok(Tlv { tag, value, raw: &d[start..self.pos] });
        } else {
            let n = (first & 0x7f) as usize;
            if n > 4 {
                bail!("DER: length too large");
            }
            let bytes = d.get(self.pos..self.pos + n).context("DER: truncated length")?;
            self.pos += n;
            bytes.iter().fold(0usize, |a, &b| a << 8 | b as usize)
        };
        let value = d.get(self.pos..self.pos + len).context("DER: truncated value")?;
        self.pos += len;
        Ok(Tlv { tag, value, raw: &d[start..self.pos] })
    }
}

/// Parses exactly one element.
pub fn parse(data: &[u8]) -> Result<Tlv<'_>> {
    let mut r = Reader::new(data);
    let t = r.read()?;
    Ok(t)
}

// ---- Writer ----

pub fn tlv(tag: u8, content: &[u8]) -> Vec<u8> {
    let mut out = vec![tag];
    let n = content.len();
    if n < 0x80 {
        out.push(n as u8);
    } else {
        let bytes: Vec<u8> = n.to_be_bytes().iter().copied().skip_while(|&b| b == 0).collect();
        out.push(0x80 | bytes.len() as u8);
        out.extend(bytes);
    }
    out.extend_from_slice(content);
    out
}

pub fn seq(parts: &[Vec<u8>]) -> Vec<u8> {
    tlv(SEQUENCE, &parts.concat())
}

pub fn set(parts: &[Vec<u8>]) -> Vec<u8> {
    tlv(SET, &parts.concat())
}

/// Positive INTEGER from big-endian magnitude bytes.
pub fn uint(be: &[u8]) -> Vec<u8> {
    let mut v: Vec<u8> = be.iter().copied().skip_while(|&b| b == 0).collect();
    if v.is_empty() || v[0] & 0x80 != 0 {
        v.insert(0, 0);
    }
    tlv(INTEGER, &v)
}

pub fn oid(dotted: &str) -> Vec<u8> {
    let parts: Vec<u64> = dotted.split('.').map(|p| p.parse().expect("valid OID")).collect();
    let mut body = Vec::new();
    let mut push = |mut v: u64| {
        let mut tmp = vec![(v & 0x7f) as u8];
        v >>= 7;
        while v > 0 {
            tmp.push(0x80 | (v & 0x7f) as u8);
            v >>= 7;
        }
        tmp.reverse();
        body.extend(tmp);
    };
    push(parts[0] * 40 + parts[1]);
    for &p in &parts[2..] {
        push(p);
    }
    tlv(OID, &body)
}

pub fn null() -> Vec<u8> {
    vec![NULL, 0]
}

/// Context-specific explicit tag `[n]`.
pub fn explicit(n: u8, inner: &[u8]) -> Vec<u8> {
    tlv(0xa0 | n, inner)
}

pub fn bit_string(bytes: &[u8]) -> Vec<u8> {
    let mut v = vec![0u8];
    v.extend_from_slice(bytes);
    tlv(BIT_STRING, &v)
}

/// Civil date (UTC) from Unix seconds.
pub fn civil(secs: u64) -> (i64, u32, u32, u32, u32, u32) {
    let days = (secs / 86400) as i64;
    let rem = secs % 86400;
    // Howard Hinnant's civil_from_days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = if m <= 2 { y + 1 } else { y };
    (y, m, d, (rem / 3600) as u32, (rem / 60 % 60) as u32, (rem % 60) as u32)
}

/// X.509 Time: UTCTime through 2049, GeneralizedTime after (RFC 5280 4.1.2.5).
pub fn time(secs: u64) -> Vec<u8> {
    let (y, mo, d, h, mi, s) = civil(secs);
    if y < 2050 {
        tlv(UTC_TIME, format!("{:02}{mo:02}{d:02}{h:02}{mi:02}{s:02}Z", y % 100).as_bytes())
    } else {
        tlv(GENERALIZED_TIME, format!("{y:04}{mo:02}{d:02}{h:02}{mi:02}{s:02}Z").as_bytes())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() {
        let enc = seq(&[uint(&[0x80]), oid("1.2.840.113549.1.1.11"), null(), tlv(OCTET_STRING, &[7u8; 300])]);
        let t = parse(&enc).unwrap().expect(SEQUENCE).unwrap();
        let c = t.children().unwrap();
        assert_eq!(c[0].value, &[0, 0x80]);
        assert_eq!(c[0].as_u64().unwrap(), 0x80);
        assert_eq!(c[1].as_oid().unwrap(), "1.2.840.113549.1.1.11");
        assert_eq!(c[2].tag, NULL);
        assert_eq!(c[3].octets().unwrap().len(), 300);
    }

    #[test]
    fn ber_indefinite_and_constructed_octets() {
        // 0x24 0x80 { 04 02 aa bb, 04 01 cc } 00 00
        let data = [0x24, 0x80, 0x04, 0x02, 0xaa, 0xbb, 0x04, 0x01, 0xcc, 0x00, 0x00];
        let t = parse(&data).unwrap();
        assert_eq!(t.octets().unwrap(), vec![0xaa, 0xbb, 0xcc]);
        assert_eq!(t.raw.len(), data.len());
    }

    #[test]
    fn dates() {
        assert_eq!(civil(0), (1970, 1, 1, 0, 0, 0));
        assert_eq!(civil(951_782_400), (2000, 2, 29, 0, 0, 0));
        assert_eq!(civil(4_102_444_799), (2099, 12, 31, 23, 59, 59));
        assert_eq!(time(0), tlv(UTC_TIME, b"700101000000Z"));
        assert_eq!(time(2_524_608_000), tlv(GENERALIZED_TIME, b"20500101000000Z"));
    }
}
