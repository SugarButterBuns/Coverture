//! The platform's resources, read from `android.jar`: IDs of `@android:` resources,
//! the formats and enum/flag values of `android:` attributes, and the platform
//! version that `aapt2 link` writes into the manifest.

use std::collections::HashMap;

use anyhow::{bail, Context, Result};

use super::bin::{read_pool, RES_STRING_POOL_TYPE, RES_TABLE_PACKAGE_TYPE, RES_TABLE_TYPE_SPEC_TYPE, RES_TABLE_TYPE_TYPE};
use super::value::AttrDef;
use crate::zip;

const SPEC_PUBLIC: u32 = 0x4000_0000;
const FLAG_COMPLEX: u16 = 0x0001;
const FLAG_COMPACT: u16 = 0x0008;
const TYPE_FLAG_SPARSE: u8 = 0x01;
const TYPE_FLAG_OFFSET16: u8 = 0x02;
/// `RES_TABLE_STAGED_ALIAS_TYPE`: (staged ID, finalized ID) pairs.
const RES_TABLE_STAGED_ALIAS_TYPE: u16 = 0x0206;
pub const ATTR_TYPE: u32 = 0x0100_0000;

/// What the app's resources may refer to in the platform.
pub struct Framework {
    /// `(type, name)` → ID, public resources only (as `aapt2` allows).
    ids: HashMap<(String, String), u32>,
    attrs: HashMap<u32, AttrDef>,
    /// `android:versionCode` / `android:versionName` of the platform's manifest:
    /// `compileSdkVersion` and its codename.
    pub version_code: u32,
    pub version_name: String,
}

fn rd16(d: &[u8], at: usize) -> Result<u16> {
    Ok(u16::from_le_bytes(d.get(at..at + 2).context("android.jar: truncated resource table")?.try_into()?))
}

fn rd32(d: &[u8], at: usize) -> Result<u32> {
    Ok(u32::from_le_bytes(d.get(at..at + 4).context("android.jar: truncated resource table")?.try_into()?))
}

impl Framework {
    pub fn load(android_jar: &[u8]) -> Result<Framework> {
        let arsc = zip::read_entry(android_jar, "resources.arsc")?.context("android.jar has no resources.arsc")?;
        let manifest = zip::read_entry(android_jar, "AndroidManifest.xml")?.context("android.jar has no AndroidManifest.xml")?;
        let (ids, attrs) = parse_table(&arsc)?;
        let (version_code, version_name) = parse_manifest_version(&manifest)?;
        Ok(Framework { ids, attrs, version_code, version_name })
    }

    pub fn id(&self, ty: &str, name: &str) -> Option<u32> {
        self.ids.get(&(ty.to_string(), name.to_string())).copied()
    }

    pub fn attr(&self, id: u32) -> Option<&AttrDef> {
        self.attrs.get(&id)
    }
}

type Tables = (HashMap<(String, String), u32>, HashMap<u32, AttrDef>);
/// attr ID → (format, [(symbol ID, value)])
type Bags = HashMap<u32, (u32, Vec<(u32, u32)>)>;

fn parse_table(d: &[u8]) -> Result<Tables> {
    let header_size = rd16(d, 2)? as usize;
    let mut at = header_size;
    // The global value pool is not needed: attribute bags hold only integers.
    let mut ids = HashMap::new();
    let mut public: HashMap<u32, bool> = HashMap::new();
    let mut bags = Bags::new();
    let mut aliases: HashMap<u32, u32> = HashMap::new();
    while at + 8 <= d.len() {
        let ty = rd16(d, at)?;
        let size = rd32(d, at + 4)? as usize;
        if size < 8 {
            bail!("android.jar: bad chunk size");
        }
        if ty == RES_TABLE_PACKAGE_TYPE {
            parse_package(&d[at..at + size], &mut ids, &mut public, &mut bags, &mut aliases)?;
        }
        at += size;
    }
    // A resource added in a new platform is listed under a temporary "staged" ID
    // as well as its final one; like aapt2, always use the final ID, which is the
    // one older Android versions know.
    for id in ids.values_mut() {
        if let Some(&fin) = aliases.get(id) {
            if let Some(bag) = bags.get(id).cloned() {
                bags.entry(fin).or_insert(bag);
            }
            *id = fin;
        }
    }
    // Symbol names are `id` resources of the same table.
    let id_names: HashMap<u32, String> =
        ids.iter().filter(|((t, _), _)| t == "id").map(|((_, n), &v)| (v, n.clone())).collect();
    let mut attrs = HashMap::new();
    for (attr, (format, syms)) in bags {
        let symbols = syms.into_iter().filter_map(|(sid, v)| id_names.get(&sid).map(|n| (n.clone(), v))).collect();
        attrs.insert(attr, AttrDef { format, symbols });
    }
    ids.retain(|_, id| public.get(id).copied().unwrap_or(false));
    Ok((ids, attrs))
}

fn parse_package(
    p: &[u8],
    ids: &mut HashMap<(String, String), u32>,
    public: &mut HashMap<u32, bool>,
    bags: &mut Bags,
    aliases: &mut HashMap<u32, u32>,
) -> Result<()> {
    let pkg_id = rd32(p, 8)?;
    let header_size = rd16(p, 2)? as usize;
    let type_strings = rd32(p, 8 + 4 + 256)? as usize;
    let key_strings = rd32(p, 8 + 4 + 256 + 8)? as usize;
    let types = read_pool(&p[type_strings..])?;
    let keys = read_pool(&p[key_strings..])?;
    let mut at = header_size;
    while at + 8 <= p.len() {
        let ty = rd16(p, at)?;
        let hsize = rd16(p, at + 2)? as usize;
        let size = rd32(p, at + 4)? as usize;
        let c = &p[at..at + size];
        match ty {
            RES_STRING_POOL_TYPE => {}
            RES_TABLE_STAGED_ALIAS_TYPE => {
                let count = rd32(c, 8)? as usize;
                for k in 0..count {
                    aliases.insert(rd32(c, hsize + k * 8)?, rd32(c, hsize + k * 8 + 4)?);
                }
            }
            RES_TABLE_TYPE_SPEC_TYPE => {
                let type_id = c[8] as u32;
                let count = rd32(c, 12)? as usize;
                for e in 0..count {
                    let flags = rd32(c, hsize + e * 4)?;
                    let id = (pkg_id << 24) | (type_id << 16) | e as u32;
                    public.insert(id, flags & SPEC_PUBLIC != 0);
                }
            }
            RES_TABLE_TYPE_TYPE => {
                let type_id = c[8] as u32;
                let flags = c[9];
                let count = rd32(c, 12)? as usize;
                let entries_start = rd32(c, 16)? as usize;
                let type_name = types.get(type_id as usize - 1).context("android.jar: bad type id")?;
                let mut offsets: Vec<(usize, usize)> = Vec::new();
                if flags & TYPE_FLAG_SPARSE != 0 {
                    for k in 0..count {
                        let idx = rd16(c, hsize + k * 4)? as usize;
                        let off = rd16(c, hsize + k * 4 + 2)? as usize * 4;
                        offsets.push((idx, off));
                    }
                } else if flags & TYPE_FLAG_OFFSET16 != 0 {
                    for k in 0..count {
                        let off = rd16(c, hsize + k * 2)?;
                        if off != 0xffff {
                            offsets.push((k, off as usize * 4));
                        }
                    }
                } else {
                    for k in 0..count {
                        let off = rd32(c, hsize + k * 4)?;
                        if off != 0xffff_ffff {
                            offsets.push((k, off as usize));
                        }
                    }
                }
                for (idx, off) in offsets {
                    let e = entries_start + off;
                    let esize = rd16(c, e)?;
                    let eflags = rd16(c, e + 2)?;
                    let key = if eflags & FLAG_COMPACT != 0 { esize as usize } else { rd32(c, e + 4)? as usize };
                    let id = (pkg_id << 24) | (type_id << 16) | idx as u32;
                    let name = keys.get(key).context("android.jar: bad key index")?;
                    ids.insert((type_name.clone(), name.clone()), id);
                    if type_name == "attr" && eflags & FLAG_COMPLEX != 0 && !bags.contains_key(&id) {
                        let count = rd32(c, e + 12)? as usize;
                        let mut format = 0;
                        let mut syms = Vec::new();
                        let mut m = e + esize as usize;
                        for _ in 0..count {
                            let name = rd32(c, m)?;
                            let data = rd32(c, m + 8)?;
                            if name == ATTR_TYPE {
                                format = data;
                            } else if name & 0xffff_0000 != 0x0100_0000 {
                                // (0x0100xxxx keys are meta: type, min, max, l10n.)
                                syms.push((name, data));
                            }
                            m += 12;
                        }
                        bags.insert(id, (format, syms));
                    }
                }
            }
            _ => {}
        }
        at += size;
    }
    Ok(())
}

/// Reads `android:versionCode` and `android:versionName` from the root element
/// of a binary manifest.
fn parse_manifest_version(d: &[u8]) -> Result<(u32, String)> {
    let mut at = rd16(d, 2)? as usize;
    let mut strings = Vec::new();
    while at + 8 <= d.len() {
        let ty = rd16(d, at)?;
        let size = rd32(d, at + 4)? as usize;
        match ty {
            RES_STRING_POOL_TYPE => strings = read_pool(&d[at..at + size])?,
            0x0102 => {
                // RES_XML_START_ELEMENT_TYPE: header (16) + attrExt.
                let ext = at + 16;
                let attr_start = rd16(d, ext + 8)? as usize;
                let attr_size = rd16(d, ext + 10)? as usize;
                let count = rd16(d, ext + 12)? as usize;
                let (mut code, mut name) = (None, None);
                for k in 0..count {
                    let a = ext + attr_start + k * attr_size;
                    let attr_name = strings.get(rd32(d, a + 4)? as usize).map(String::as_str);
                    let raw = rd32(d, a + 8)?;
                    let data_type = d[a + 15];
                    let data = rd32(d, a + 16)?;
                    match attr_name {
                        Some("versionCode") => code = Some(data),
                        Some("versionName") => {
                            let idx = if data_type == 0x03 { data } else { raw };
                            name = strings.get(idx as usize).cloned();
                        }
                        _ => {}
                    }
                }
                return Ok((
                    code.context("android.jar manifest has no versionCode")?,
                    name.context("android.jar manifest has no versionName")?,
                ));
            }
            _ => {}
        }
        at += size;
    }
    bail!("android.jar manifest has no root element")
}
