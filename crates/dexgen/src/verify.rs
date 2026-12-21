//! An independent DEX reader that checks the structural invariants ART's
//! verifier enforces (checksums, sort orders, map list, class data), and
//! returns a summary of the classes. Used by tests and by `apkbuild` as a
//! self-check before packaging.

use crate::encoding::{adler32, read_uleb128};
use sha1::{Digest, Sha1};

/// A method as read back from a DEX file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MethodInfo {
    pub name: String,
    pub descriptor: String,
    pub access: u32,
    /// `(registers, ins, outs, insns)` for methods with code.
    pub code: Option<(u16, u16, u16, Vec<u16>)>,
}

/// A class as read back from a DEX file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClassInfo {
    pub descriptor: String,
    pub superclass: String,
    pub interfaces: Vec<String>,
    pub access: u32,
    /// `(name, type descriptor, access)`.
    pub fields: Vec<(String, String, u32)>,
    pub methods: Vec<MethodInfo>,
}

struct R<'a> {
    d: &'a [u8],
}

impl R<'_> {
    fn u16(&self, at: usize) -> Result<u16, String> {
        self.d.get(at..at + 2).map(|b| u16::from_le_bytes([b[0], b[1]])).ok_or_else(|| format!("read past end at {at:#x}"))
    }
    fn u32(&self, at: usize) -> Result<u32, String> {
        self.d
            .get(at..at + 4)
            .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
            .ok_or_else(|| format!("read past end at {at:#x}"))
    }
    fn uleb(&self, at: &mut usize) -> Result<u32, String> {
        let (v, n) = read_uleb128(self.d.get(*at..).unwrap_or(&[])).ok_or("bad uleb128")?;
        *at += n;
        Ok(v)
    }
}

fn decode_mutf8(b: &[u8]) -> Result<Vec<u16>, String> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let c = b[i] as u16;
        if c & 0x80 == 0 {
            out.push(c);
            i += 1;
        } else if c & 0xe0 == 0xc0 {
            let c2 = *b.get(i + 1).ok_or("truncated mutf8")? as u16;
            out.push((c & 0x1f) << 6 | (c2 & 0x3f));
            i += 2;
        } else if c & 0xf0 == 0xe0 {
            let c2 = *b.get(i + 1).ok_or("truncated mutf8")? as u16;
            let c3 = *b.get(i + 2).ok_or("truncated mutf8")? as u16;
            out.push((c & 0x0f) << 12 | (c2 & 0x3f) << 6 | (c3 & 0x3f));
            i += 3;
        } else {
            return Err("invalid mutf8".into());
        }
    }
    Ok(out)
}

/// Parses and checks `dex`; returns the classes it defines.
pub fn check(dex: &[u8]) -> Result<Vec<ClassInfo>, String> {
    let r = R { d: dex };
    if dex.len() < 0x70 || &dex[0..4] != b"dex\n" || dex[7] != 0 {
        return Err("bad magic".into());
    }
    if r.u32(32)? as usize != dex.len() {
        return Err("file_size mismatch".into());
    }
    if r.u32(36)? != 0x70 || r.u32(40)? != 0x1234_5678 {
        return Err("bad header_size/endian_tag".into());
    }
    if r.u32(8)? != adler32(&dex[12..]) {
        return Err("checksum mismatch".into());
    }
    if dex[12..32] != Sha1::digest(&dex[32..])[..] {
        return Err("signature mismatch".into());
    }
    let section = |i: usize| -> Result<(usize, usize), String> {
        Ok((r.u32(56 + 8 * i)? as usize, r.u32(60 + 8 * i)? as usize))
    };
    let (n_str, str_off) = section(0)?;
    let (n_ty, ty_off) = section(1)?;
    let (n_pr, pr_off) = section(2)?;
    let (n_fi, fi_off) = section(3)?;
    let (n_me, me_off) = section(4)?;
    let (n_cl, cl_off) = section(5)?;
    let data_size = r.u32(104)? as usize;
    let data_off = r.u32(108)? as usize;
    if data_off + data_size != dex.len() || !data_size.is_multiple_of(4) {
        return Err("data section must run to the end and be a multiple of 4".into());
    }

    // Map list: sorted by offset, header first, sections match the header.
    let map_off = r.u32(52)? as usize;
    if !map_off.is_multiple_of(4) || map_off < data_off {
        return Err("map_list misplaced".into());
    }
    let n_map = r.u32(map_off)? as usize;
    let mut prev_off = None;
    let mut seen_types = std::collections::HashSet::new();
    for i in 0..n_map {
        let at = map_off + 4 + 12 * i;
        let (ty, size, off) = (r.u16(at)?, r.u32(at + 4)? as usize, r.u32(at + 8)? as usize);
        if size == 0 {
            return Err(format!("map item {ty:#x} has size 0"));
        }
        if let Some(p) = prev_off {
            if off <= p {
                return Err("map_list not sorted by offset".into());
            }
        } else if ty != 0 || off != 0 {
            return Err("map_list must start with the header".into());
        }
        if !seen_types.insert(ty) {
            return Err(format!("map item type {ty:#x} repeated"));
        }
        let expect = match ty {
            1 => Some((n_str, str_off)),
            2 => Some((n_ty, ty_off)),
            3 => Some((n_pr, pr_off)),
            4 => Some((n_fi, fi_off)),
            5 => Some((n_me, me_off)),
            6 => Some((n_cl, cl_off)),
            0x1000 => Some((1, map_off)),
            _ => None,
        };
        if let Some(e) = expect
            && e != (size, off) {
                return Err(format!("map item {ty:#x} disagrees with header"));
            }
        prev_off = Some(off);
    }

    // Strings: strictly sorted by UTF-16 units.
    let mut strings: Vec<String> = Vec::with_capacity(n_str);
    let mut prev: Option<Vec<u16>> = None;
    for i in 0..n_str {
        let mut at = r.u32(str_off + 4 * i)? as usize;
        let units = r.uleb(&mut at)? as usize;
        let end = dex[at..].iter().position(|&b| b == 0).ok_or("unterminated string")? + at;
        let u = decode_mutf8(&dex[at..end])?;
        if u.len() != units {
            return Err(format!("string {i}: utf16_size mismatch"));
        }
        if let Some(p) = &prev
            && *p >= u {
                return Err(format!("string_ids not strictly sorted at {i}"));
            }
        strings.push(String::from_utf16_lossy(&u));
        prev = Some(u);
    }
    let string = |i: u32| strings.get(i as usize).cloned().ok_or_else(|| format!("bad string index {i}"));

    // Types: strictly sorted by string index.
    let mut type_str = Vec::with_capacity(n_ty);
    let mut prev_t = None;
    for i in 0..n_ty {
        let s = r.u32(ty_off + 4 * i)?;
        if prev_t.is_some_and(|p| p >= s) {
            return Err("type_ids not strictly sorted".into());
        }
        prev_t = Some(s);
        type_str.push(string(s)?);
    }
    let ty = |i: u32| type_str.get(i as usize).cloned().ok_or_else(|| format!("bad type index {i}"));
    let type_list = |off: usize| -> Result<Vec<u32>, String> {
        if off == 0 {
            return Ok(vec![]);
        }
        if !off.is_multiple_of(4) {
            return Err("unaligned type_list".into());
        }
        let n = r.u32(off)? as usize;
        (0..n).map(|k| r.u16(off + 4 + 2 * k).map(|v| v as u32)).collect()
    };

    // Protos: strictly sorted; shorty consistent.
    let mut protos: Vec<String> = Vec::with_capacity(n_pr);
    let mut prev_p: Option<(u32, Vec<u32>)> = None;
    for i in 0..n_pr {
        let at = pr_off + 12 * i;
        let shorty = string(r.u32(at)?)?;
        let ret = r.u32(at + 4)?;
        let params = type_list(r.u32(at + 8)? as usize)?;
        let key = (ret, params.clone());
        if prev_p.as_ref().is_some_and(|p| *p >= key) {
            return Err("proto_ids not strictly sorted".into());
        }
        let mut desc = String::from("(");
        let mut expect_shorty = String::new();
        let short = |d: &str| if d.starts_with('L') || d.starts_with('[') { 'L' } else { d.chars().next().unwrap() };
        let ret_s = ty(ret)?;
        expect_shorty.push(short(&ret_s));
        for p in &params {
            let t = ty(*p)?;
            expect_shorty.push(short(&t));
            desc.push_str(&t);
        }
        desc.push(')');
        desc.push_str(&ret_s);
        if shorty != expect_shorty {
            return Err(format!("proto {desc}: shorty {shorty} != {expect_shorty}"));
        }
        protos.push(desc);
        prev_p = Some(key);
    }

    // Field and method ids: strictly sorted.
    let mut fields = Vec::with_capacity(n_fi);
    let mut prev_f = None;
    for i in 0..n_fi {
        let at = fi_off + 8 * i;
        let key = (r.u16(at)?, r.u32(at + 4)?, r.u16(at + 2)?);
        if prev_f.is_some_and(|p| p >= key) {
            return Err("field_ids not strictly sorted".into());
        }
        prev_f = Some(key);
        fields.push((string(key.1)?, ty(key.2 as u32)?));
    }
    let mut methods = Vec::with_capacity(n_me);
    let mut prev_m = None;
    for i in 0..n_me {
        let at = me_off + 8 * i;
        let key = (r.u16(at)?, r.u32(at + 4)?, r.u16(at + 2)?);
        if prev_m.is_some_and(|p| p >= key) {
            return Err("method_ids not strictly sorted".into());
        }
        prev_m = Some(key);
        let p = protos.get(key.2 as usize).ok_or("bad proto index")?.clone();
        methods.push((key.0 as u32, string(key.1)?, p));
    }

    // Classes.
    let mut out: Vec<ClassInfo> = Vec::with_capacity(n_cl);
    for i in 0..n_cl {
        let at = cl_off + 32 * i;
        let desc = ty(r.u32(at)?)?;
        let access = r.u32(at + 4)?;
        let superclass = ty(r.u32(at + 8)?)?;
        let interfaces = type_list(r.u32(at + 12)? as usize)?.into_iter().map(ty).collect::<Result<Vec<_>, _>>()?;
        if !out.iter().any(|c| c.descriptor == superclass) {
            // Fine if external; if defined later in this file it's an error.
            for j in i + 1..n_cl {
                if ty(r.u32(cl_off + 32 * j)?)? == superclass {
                    return Err(format!("{desc}: superclass defined after subclass"));
                }
            }
        }
        let mut info =
            ClassInfo { descriptor: desc.clone(), superclass, interfaces, access, fields: vec![], methods: vec![] };
        let cd = r.u32(at + 24)? as usize;
        if cd != 0 {
            let mut p = cd;
            let counts = [r.uleb(&mut p)?, r.uleb(&mut p)?, r.uleb(&mut p)?, r.uleb(&mut p)?];
            for (list, &n) in counts[..2].iter().enumerate() {
                let mut idx = 0u32;
                for k in 0..n {
                    let diff = r.uleb(&mut p)?;
                    if k > 0 && diff == 0 {
                        return Err(format!("{desc}: duplicate field index"));
                    }
                    idx += diff;
                    let acc = r.uleb(&mut p)?;
                    let is_static = acc & 0x8 != 0;
                    if is_static != (list == 0) {
                        return Err(format!("{desc}: field in wrong static/instance list"));
                    }
                    let (name, t) = fields.get(idx as usize).ok_or("bad field index")?.clone();
                    info.fields.push((name, t, acc));
                }
            }
            for (list, &n) in counts[2..].iter().enumerate() {
                let mut idx = 0u32;
                for k in 0..n {
                    let diff = r.uleb(&mut p)?;
                    if k > 0 && diff == 0 {
                        return Err(format!("{desc}: duplicate method index"));
                    }
                    idx += diff;
                    let acc = r.uleb(&mut p)?;
                    let code_off = r.uleb(&mut p)? as usize;
                    let (cls, name, proto) = methods.get(idx as usize).ok_or("bad method index")?.clone();
                    if ty(cls)? != desc {
                        return Err(format!("{desc}: defines method of another class"));
                    }
                    let direct = acc & (0x8 | 0x2 | 0x10000) != 0;
                    if direct != (list == 0) {
                        return Err(format!("{desc}.{name}: method in wrong direct/virtual list"));
                    }
                    let native_or_abstract = acc & (0x100 | 0x400) != 0;
                    if native_or_abstract != (code_off == 0) {
                        return Err(format!("{desc}.{name}: code presence inconsistent with access flags"));
                    }
                    let code = if code_off != 0 {
                        if !code_off.is_multiple_of(4) {
                            return Err("unaligned code_item".into());
                        }
                        let regs = r.u16(code_off)?;
                        let ins = r.u16(code_off + 2)?;
                        let outs = r.u16(code_off + 4)?;
                        let n_insns = r.u32(code_off + 12)? as usize;
                        if ins > regs {
                            return Err(format!("{desc}.{name}: ins > registers"));
                        }
                        let static_ = acc & 0x8 != 0;
                        let expect_ins = param_words(&proto) + if static_ { 0 } else { 1 };
                        if ins != expect_ins {
                            return Err(format!("{desc}.{name}: ins {ins} != {expect_ins}"));
                        }
                        let insns = (0..n_insns).map(|k| r.u16(code_off + 16 + 2 * k)).collect::<Result<_, _>>()?;
                        Some((regs, ins, outs, insns))
                    } else {
                        None
                    };
                    info.methods.push(MethodInfo { name, descriptor: proto, access: acc, code });
                }
            }
        }
        out.push(info);
    }
    Ok(out)
}

fn param_words(desc: &str) -> u16 {
    let inner = &desc[1..desc.find(')').unwrap()];
    let b = inner.as_bytes();
    let mut i = 0;
    let mut words = 0;
    while i < b.len() {
        let start = i;
        while b[i] == b'[' {
            i += 1;
        }
        if b[i] == b'L' {
            while b[i] != b';' {
                i += 1;
            }
        }
        words += if i == start && (b[i] == b'J' || b[i] == b'D') { 2 } else { 1 };
        i += 1;
    }
    words
}
