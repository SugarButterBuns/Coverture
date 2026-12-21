//! Writing `resources.arsc`: one package, its types, and an entry table per
//! (type, configuration), in the dense layout `aapt2` uses below API 26.

use std::collections::BTreeMap;

use super::bin::*;
use super::config::Config;
use super::framework::ATTR_TYPE;
use super::value::{Item, TYPE_INT_BOOLEAN, TYPE_INT_DEC, TYPE_STRING};

const FLAG_COMPLEX: u16 = 0x0001;
const FLAG_WEAK: u16 = 0x0004;

/// A resource value in one configuration.
#[derive(Clone, Debug, PartialEq)]
pub enum Val {
    Item(Item),
    /// A file resource: its path in the APK.
    File(String),
    /// An `<attr>` with its format mask.
    Attr(u32),
    /// A style: parent (0 for none) and items sorted by attribute ID.
    Style { parent: u32, items: Vec<(u32, Item)> },
    /// An `id` resource.
    Id,
}

pub struct Entry {
    pub name: String,
    pub values: BTreeMap<Config, Val>,
}

pub struct Type {
    pub name: String,
    /// Sorted by name; the position is the entry ID.
    pub entries: Vec<Entry>,
}

fn value(out: &mut Buf, item: &Item, pool: &StringPool) {
    let (ty, data) = match item {
        Item::Prim(t, d) => (*t, *d),
        Item::Str(s) => (TYPE_STRING, pool.get(s).expect("string added to the pool")),
    };
    out.u16(8);
    out.u8(0);
    out.u8(ty);
    out.u32(data);
}

/// Writes the table. Types get IDs 1, 2, ... in the order given.
pub fn write(package_id: u8, package_name: &str, types: &[Type]) -> Vec<u8> {
    // Global value pool, ordered as aapt2 sorts it: values before file paths,
    // then by the configuration a string is first used in, then by the string.
    let mut first_use: BTreeMap<String, (u8, Config)> = BTreeMap::new();
    let mut keys = StringPool::new();
    let mut type_names = StringPool::new();
    for t in types {
        type_names.add(&t.name);
        for e in &t.entries {
            keys.add(&e.name);
            for (config, v) in &e.values {
                let mut used = |s: &String, priority: u8| {
                    let slot = first_use.entry(s.clone()).or_insert((priority, *config));
                    *slot = (*slot).min((priority, *config));
                };
                match v {
                    Val::Item(Item::Str(s)) => used(s, 0),
                    Val::File(s) => used(s, 1),
                    Val::Style { items, .. } => {
                        for (_, i) in items {
                            if let Item::Str(s) = i {
                                used(s, 0);
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    let mut order: Vec<(&(u8, Config), &String)> = first_use.iter().map(|(s, k)| (k, s)).collect();
    order.sort();
    let mut values = StringPool::new();
    for (_, s) in order {
        values.add(s);
    }

    let mut out = Buf::new();
    let table = out.begin_chunk(RES_TABLE_TYPE, 12);
    out.u32(1); // package count
    values.write(&mut out, true);

    let pkg = out.begin_chunk(RES_TABLE_PACKAGE_TYPE, 288);
    out.u32(package_id as u32);
    let mut name: Vec<u16> = package_name.encode_utf16().collect();
    assert!(name.len() < 128, "package name too long");
    name.resize(128, 0);
    for u in name {
        out.u16(u);
    }
    let type_strings_at = out.len();
    out.u32(0); // typeStrings
    out.u32(0); // lastPublicType
    let key_strings_at = out.len();
    out.u32(0); // keyStrings
    out.u32(0); // lastPublicKey
    out.u32(0); // typeIdOffset
    let off = (out.len() - pkg) as u32;
    out.set_u32(type_strings_at, off);
    type_names.write(&mut out, false);
    let off = (out.len() - pkg) as u32;
    out.set_u32(key_strings_at, off);
    keys.write(&mut out, true);

    for (ti, t) in types.iter().enumerate() {
        let type_id = (ti + 1) as u8;
        let mut configs: Vec<Config> = t.entries.iter().flat_map(|e| e.values.keys().copied()).collect();
        configs.sort();
        configs.dedup();

        let spec = out.begin_chunk(RES_TABLE_TYPE_SPEC_TYPE, 16);
        out.u8(type_id);
        out.u8(0);
        out.u16(configs.len() as u16);
        out.u32(t.entries.len() as u32);
        for e in &t.entries {
            // Which qualifiers this entry varies by: every pair of its configs, compared.
            let cs: Vec<&Config> = e.values.keys().collect();
            let mask = cs.iter().enumerate().flat_map(|(i, a)| cs[i + 1..].iter().map(move |b| a.diff(b))).fold(0, |m, d| m | d);
            out.u32(mask);
        }
        out.end_chunk(spec);

        for config in &configs {
            let chunk = out.begin_chunk(RES_TABLE_TYPE_TYPE, 84);
            out.u8(type_id);
            out.u8(0); // flags: dense
            out.u16(0);
            out.u32(t.entries.len() as u32);
            out.u32(84 + 4 * t.entries.len() as u32); // entriesStart
            out.bytes(&config.to_bytes());
            let offsets_at = out.len();
            for _ in &t.entries {
                out.u32(NO_INDEX);
            }
            let entries_start = out.len();
            for (ei, e) in t.entries.iter().enumerate() {
                let Some(v) = e.values.get(config) else { continue };
                let off = (out.len() - entries_start) as u32;
                out.set_u32(offsets_at + ei * 4, off);
                let key = keys.get(&e.name).unwrap();
                let map = |out: &mut Buf, parent: u32, n: usize| {
                    out.u16(16);
                    out.u16(FLAG_COMPLEX);
                    out.u32(key);
                    out.u32(parent);
                    out.u32(n as u32);
                };
                match v {
                    Val::Item(item) => {
                        out.u16(8);
                        out.u16(0);
                        out.u32(key);
                        value(&mut out, item, &values);
                    }
                    Val::File(path) => {
                        out.u16(8);
                        out.u16(0);
                        out.u32(key);
                        value(&mut out, &Item::Str(path.clone()), &values);
                    }
                    Val::Id => {
                        out.u16(8);
                        out.u16(FLAG_WEAK);
                        out.u32(key);
                        value(&mut out, &Item::Prim(TYPE_INT_BOOLEAN, 0), &values);
                    }
                    Val::Attr(format) => {
                        map(&mut out, 0, 1);
                        out.u32(ATTR_TYPE);
                        value(&mut out, &Item::Prim(TYPE_INT_DEC, *format), &values);
                    }
                    Val::Style { parent, items } => {
                        map(&mut out, *parent, items.len());
                        for (attr, item) in items {
                            out.u32(*attr);
                            value(&mut out, item, &values);
                        }
                    }
                }
            }
            out.end_chunk(chunk);
        }
    }
    out.end_chunk(pkg);
    out.end_chunk(table);
    out.0
}
